use audify_core::{
    LyricLine, LyricWord, MAX_SKIP_SEGMENTS_PER_TRACK, MusicLibrary, SkipSegment,
    SmartPlaylistDefinition, SmartPlaylistEngine, Track, TrackId, normalize_skip_segments,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

#[derive(Debug)]
pub enum StorageError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    InvalidValue(&'static str),
}

impl From<rusqlite::Error> for StorageError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<std::io::Error> for StorageError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

pub type StorageResult<T> = Result<T, StorageError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub track_ids: Vec<TrackId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRecord {
    pub track_id: TrackId,
    pub destination: String,
    pub state: String,
    pub bytes_downloaded: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRecord {
    pub track_id: TrackId,
    pub last_played_at_ms: u64,
    pub play_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedLyrics {
    pub track_id: TrackId,
    pub source: String,
    pub lines: Vec<LyricLine>,
    pub fetched_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHistoryRecord {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub artwork_url: Option<String>,
    pub entity_type: String,
    pub timestamp_ms: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PersistedPlaybackState {
    pub track_id: Option<TrackId>,
    pub position_ms: u64,
    pub repeat_mode: String,
    pub shuffle_enabled: bool,
    pub playback_speed: f32,
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackProviderMetadata {
    pub track_id: TrackId,
    pub artist_id: Option<String>,
    pub artists_json: Option<String>,
    pub album_id: Option<String>,
    pub is_video: bool,
    pub is_video_origin: bool,
    pub set_video_id: Option<String>,
    pub local_date_added_seconds: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackSource {
    pub track_id: TrackId,
    pub uri: String,
    pub source_type: String,
}

/// SQLite persistence boundary. Signed stream URLs and provider credentials are deliberately excluded.
pub struct AudifyDatabase {
    connection: Connection,
}

impl AudifyDatabase {
    pub fn open(path: impl AsRef<Path>) -> StorageResult<Self> {
        let connection = Connection::open(path)?;
        let database = Self { connection };
        database.migrate()?;
        Ok(database)
    }

    pub fn in_memory() -> StorageResult<Self> {
        let connection = Connection::open_in_memory()?;
        let database = Self { connection };
        database.migrate()?;
        Ok(database)
    }

    /// Opens the same database file used by the existing Room repository.
    /// `ANativeActivity.internalDataPath` may point at the app's `files` directory;
    /// in that case its parent is the app data directory containing `databases/`.
    pub fn open_android_app_data(internal_data_path: impl AsRef<Path>) -> StorageResult<Self> {
        let data_dir = android_data_directory(internal_data_path.as_ref());
        let database_dir = data_dir.join("databases");
        std::fs::create_dir_all(&database_dir)?;
        Self::open(database_dir.join("audify-library.db"))
    }

    /// Imports the legacy `audify_settings` SharedPreferences file from the app data directory.
    /// Missing files are left unmarked so a later startup can still import them.
    pub fn import_android_shared_preferences(
        &self,
        internal_data_path: impl AsRef<Path>,
    ) -> StorageResult<(bool, bool)> {
        let data_dir = android_data_directory(internal_data_path.as_ref());
        let preferences_path = data_dir.join("shared_prefs").join("audify_settings.xml");
        let xml = match std::fs::read_to_string(preferences_path) {
            Ok(xml) => Some(xml),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(StorageError::Io(error)),
        };
        let settings = self.import_legacy_settings_preferences_xml(xml.as_deref())?;
        let search = self.import_legacy_search_preferences_xml(xml.as_deref())?;
        Ok((settings, search))
    }

    /// Imports the original SharedPreferences-backed smart playlist definitions
    /// before the Rust UI starts using its SQLite-owned rules table.
    pub fn import_android_smart_playlists(
        &self,
        internal_data_path: impl AsRef<Path>,
    ) -> StorageResult<bool> {
        let path = android_data_directory(internal_data_path.as_ref())
            .join("shared_prefs")
            .join("audify_smart_playlists.xml");
        let xml = match std::fs::read_to_string(path) {
            Ok(xml) => Some(xml),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(StorageError::Io(error)),
        };
        self.import_legacy_smart_playlists_preferences_xml(xml.as_deref())
    }

    pub fn import_legacy_smart_playlists_preferences_xml(
        &self,
        xml: Option<&str>,
    ) -> StorageResult<bool> {
        let Some(xml) = xml else { return Ok(false) };
        let imported: Option<String> = self
            .connection
            .query_row(
                "SELECT value FROM rust_schema_meta WHERE key='smart_playlists_preferences_import'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if imported.as_deref() == Some("complete") {
            return Ok(false);
        }
        let Some((_, raw)) = parse_android_shared_preferences(xml)
            .into_iter()
            .find(|(key, _)| key == "definitions_v1")
        else {
            return Ok(false);
        };
        let definitions: Vec<SmartPlaylistDefinition> = serde_json::from_str(&raw)
            .map_err(|_| StorageError::InvalidValue("legacy smart playlist rules are malformed"))?;
        if definitions.len() > SmartPlaylistEngine::MAX_PLAYLISTS
            || definitions
                .iter()
                .any(|definition| SmartPlaylistEngine::validate(definition).is_err())
            || definitions
                .iter()
                .map(|definition| &definition.id)
                .collect::<std::collections::HashSet<_>>()
                .len()
                != definitions.len()
        {
            return Err(StorageError::InvalidValue(
                "legacy smart playlist rules are invalid",
            ));
        }
        let tx = self.connection.unchecked_transaction()?;
        for definition in definitions {
            let serialized = serde_json::to_string(&definition).map_err(|_| {
                StorageError::InvalidValue("could not serialize legacy smart playlist")
            })?;
            tx.execute(
                "INSERT OR IGNORE INTO rust_smart_playlists(id,definition_json,updated_at_ms) VALUES(?1,?2,unixepoch('subsec')*1000)",
                params![definition.id, serialized],
            )?;
        }
        tx.execute(
            "INSERT INTO rust_schema_meta(key,value) VALUES('smart_playlists_preferences_import','complete')
             ON CONFLICT(key) DO UPDATE SET value='complete'",
            [],
        )?;
        tx.commit()?;
        Ok(true)
    }

    fn migrate(&self) -> StorageResult<()> {
        self.connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS tracks (
                 track_id TEXT PRIMARY KEY NOT NULL,
                 title TEXT NOT NULL,
                 artist TEXT NOT NULL,
                 album TEXT,
                 duration_ms INTEGER CHECK(duration_ms IS NULL OR duration_ms >= 0),
                 artwork_url TEXT
             );
             CREATE TABLE IF NOT EXISTS playlists (
                 id INTEGER PRIMARY KEY,
                 name TEXT NOT NULL,
                 created_at INTEGER NOT NULL DEFAULT (unixepoch())
             );
             CREATE TABLE IF NOT EXISTS playlist_tracks (
                 playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                 track_id TEXT NOT NULL REFERENCES tracks(track_id) ON DELETE CASCADE,
                 position INTEGER NOT NULL CHECK(position >= 0),
                 PRIMARY KEY(playlist_id, position)
             );
             CREATE TABLE IF NOT EXISTS settings (
                 key TEXT PRIMARY KEY NOT NULL,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS downloads (
                 track_id TEXT PRIMARY KEY NOT NULL REFERENCES tracks(track_id) ON DELETE CASCADE,
                 destination TEXT NOT NULL,
                 state TEXT NOT NULL,
                 bytes_downloaded INTEGER NOT NULL DEFAULT 0 CHECK(bytes_downloaded >= 0),
                 total_bytes INTEGER CHECK(total_bytes IS NULL OR total_bytes >= 0)
             );
             CREATE TABLE IF NOT EXISTS rust_schema_meta (
                 key TEXT PRIMARY KEY NOT NULL,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS rust_favorites (
                 track_id TEXT PRIMARY KEY NOT NULL REFERENCES tracks(track_id) ON DELETE CASCADE,
                 added_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS rust_track_metadata (
                 track_id TEXT PRIMARY KEY NOT NULL REFERENCES tracks(track_id) ON DELETE CASCADE,
                 artist_id TEXT,
                 artists_json TEXT,
                 album_id TEXT,
                 is_video INTEGER NOT NULL DEFAULT 0,
                 is_video_origin INTEGER NOT NULL DEFAULT 0,
                 set_video_id TEXT,
                 local_date_added_seconds INTEGER
             );
             CREATE TABLE IF NOT EXISTS rust_track_sources (
                 track_id TEXT PRIMARY KEY NOT NULL REFERENCES tracks(track_id) ON DELETE CASCADE,
                 uri TEXT NOT NULL,
                 source_type TEXT NOT NULL CHECK(source_type IN ('content_uri','file_path'))
             );
             CREATE TABLE IF NOT EXISTS rust_history (
                 track_id TEXT PRIMARY KEY NOT NULL REFERENCES tracks(track_id) ON DELETE CASCADE,
                 last_played_at_ms INTEGER NOT NULL,
                 play_count INTEGER NOT NULL DEFAULT 1 CHECK(play_count > 0)
             );
             CREATE INDEX IF NOT EXISTS rust_history_recent ON rust_history(last_played_at_ms DESC);
             CREATE TABLE IF NOT EXISTS rust_playlists (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 legacy_id TEXT UNIQUE,
                 name TEXT NOT NULL,
                 created_at_ms INTEGER NOT NULL,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS rust_playlist_tracks (
                 playlist_id INTEGER NOT NULL REFERENCES rust_playlists(id) ON DELETE CASCADE,
                 track_id TEXT NOT NULL REFERENCES tracks(track_id) ON DELETE CASCADE,
                 position INTEGER NOT NULL CHECK(position >= 0),
                 PRIMARY KEY(playlist_id, position)
             );
             CREATE INDEX IF NOT EXISTS rust_playlist_track_ids ON rust_playlist_tracks(playlist_id, track_id);
             CREATE TABLE IF NOT EXISTS rust_smart_playlists (
                 id TEXT PRIMARY KEY NOT NULL,
                 definition_json TEXT NOT NULL,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS rust_search_history (
                 id TEXT PRIMARY KEY NOT NULL,
                 title TEXT NOT NULL,
                 subtitle TEXT NOT NULL DEFAULT '',
                 artwork_url TEXT,
                 entity_type TEXT NOT NULL DEFAULT 'TRACK',
                 timestamp_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS rust_search_queries (
                 query TEXT PRIMARY KEY COLLATE NOCASE NOT NULL,
                 timestamp_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS rust_lyrics_cache (
                 track_id TEXT PRIMARY KEY NOT NULL REFERENCES tracks(track_id) ON DELETE CASCADE,
                 source TEXT NOT NULL,
                 lines_json TEXT NOT NULL,
                 fetched_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS rust_playback_state (
                 singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
                 track_id TEXT,
                 position_ms INTEGER NOT NULL DEFAULT 0 CHECK(position_ms >= 0),
                 repeat_mode TEXT NOT NULL DEFAULT 'off',
                 shuffle_enabled INTEGER NOT NULL DEFAULT 0,
                 playback_speed REAL NOT NULL DEFAULT 1.0 CHECK(playback_speed BETWEEN 0.25 AND 4.0),
                 updated_at_ms INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO rust_schema_meta(key,value) VALUES('schema_version','2');",
        )?;
        let has_artwork_url: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tracks') WHERE name='artwork_url')",
            [],
            |row| row.get(0),
        )?;
        if !has_artwork_url {
            self.connection
                .execute_batch("ALTER TABLE tracks ADD COLUMN artwork_url TEXT;")?;
        }
        let has_added_timestamp: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('rust_track_metadata') WHERE name='local_date_added_seconds')",
            [],
            |row| row.get(0),
        )?;
        if !has_added_timestamp {
            self.connection.execute_batch(
                "ALTER TABLE rust_track_metadata ADD COLUMN local_date_added_seconds INTEGER;",
            )?;
        }
        self.import_legacy_room_v2()?;
        Ok(())
    }

    /// Imports the existing Room v2 catalog without changing Room's tables or
    /// `PRAGMA user_version`. The Rust app can therefore open the same
    /// `audify-library.db` while an older build's Room schema remains intact.
    fn import_legacy_room_v2(&self) -> StorageResult<()> {
        let imported: Option<String> = self
            .connection
            .query_row(
                "SELECT value FROM rust_schema_meta WHERE key='room_v2_import'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if imported.as_deref() == Some("complete") {
            return Ok(());
        }
        let has_table = |name: &str| -> StorageResult<bool> {
            Ok(self.connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [name],
                |row| row.get(0),
            )?)
        };
        let tx = self.connection.unchecked_transaction()?;
        if has_table("songs")? {
            tx.execute(
                "INSERT OR IGNORE INTO tracks(track_id,title,artist,album,duration_ms,artwork_url)
                 SELECT videoId,COALESCE(title,''),COALESCE(artist,''),albumName,
                   CASE WHEN durationText GLOB '[0-9]*:[0-9]*' THEN
                     CAST(substr(durationText,1,instr(durationText,':')-1) AS INTEGER)*60000 +
                     CAST(substr(durationText,instr(durationText,':')+1) AS INTEGER)*1000
                   ELSE NULL END,thumbnailUrl
                 FROM songs WHERE videoId IS NOT NULL AND videoId <> ''",
                [],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO rust_track_metadata(track_id,artist_id,artists_json,album_id,is_video,is_video_origin,set_video_id)
                 SELECT videoId,artistId,artistsJson,albumId,COALESCE(isVideo,0),COALESCE(isVideoOrigin,0),setVideoId
                 FROM songs WHERE videoId IS NOT NULL AND videoId <> ''",
                [],
            )?;
        }
        if has_table("favorites")? {
            tx.execute(
                "INSERT OR IGNORE INTO rust_favorites(track_id,added_at_ms)
                 SELECT videoId,addedAt FROM favorites WHERE videoId IN (SELECT track_id FROM tracks)",
                [],
            )?;
        }
        if has_table("history")? {
            tx.execute(
                "INSERT OR IGNORE INTO rust_history(track_id,last_played_at_ms,play_count)
                 SELECT videoId,lastPlayedAt,MAX(playCount,1) FROM history
                 WHERE videoId IN (SELECT track_id FROM tracks)",
                [],
            )?;
        }
        if has_table("playlists")? {
            let room_playlist_schema: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('playlists') WHERE name='playlistId')",
                [], |row| row.get(0),
            )?;
            if room_playlist_schema {
                tx.execute(
                    "INSERT OR IGNORE INTO rust_playlists(legacy_id,name,created_at_ms,updated_at_ms)
                     SELECT playlistId,COALESCE(title,''),createdAt,updatedAt FROM playlists
                     WHERE playlistId IS NOT NULL AND playlistId <> ''",
                    [],
                )?;
                if has_table("playlist_songs")? {
                    tx.execute(
                        "INSERT OR IGNORE INTO rust_playlist_tracks(playlist_id,track_id,position)
                         SELECT rp.id,ps.videoId,ps.position FROM playlist_songs ps
                         JOIN rust_playlists rp ON rp.legacy_id=ps.playlistId
                         JOIN tracks t ON t.track_id=ps.videoId",
                        [],
                    )?;
                }
            } else {
                let rust_v1_schema: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('playlists') WHERE name='id')",
                    [],
                    |row| row.get(0),
                )?;
                if rust_v1_schema {
                    tx.execute(
                        "INSERT OR IGNORE INTO rust_playlists(id,name,created_at_ms,updated_at_ms)
                         SELECT id,name,created_at*1000,created_at*1000 FROM playlists",
                        [],
                    )?;
                    if has_table("playlist_tracks")? {
                        tx.execute(
                            "INSERT OR IGNORE INTO rust_playlist_tracks(playlist_id,track_id,position)
                             SELECT playlist_id,track_id,position FROM playlist_tracks
                             WHERE track_id IN (SELECT track_id FROM tracks)",
                            [],
                        )?;
                    }
                }
            }
        }
        tx.execute(
            "INSERT INTO rust_schema_meta(key,value) VALUES('room_v2_import','complete')
             ON CONFLICT(key) DO UPDATE SET value='complete'",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn save_track(&self, track: &Track) -> StorageResult<()> {
        let duration = track
            .duration_ms
            .map(|value| {
                i64::try_from(value).map_err(|_| {
                    StorageError::InvalidValue("duration_ms exceeds SQLite integer range")
                })
            })
            .transpose()?;
        self.connection.execute(
            "INSERT INTO tracks(track_id,title,artist,album,duration_ms,artwork_url) VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(track_id) DO UPDATE SET title=excluded.title, artist=excluded.artist, album=excluded.album,
             duration_ms=excluded.duration_ms, artwork_url=excluded.artwork_url",
            params![track.id.0, track.title, track.artist, track.album, duration, track.artwork_url],
        )?;
        Ok(())
    }

    /// Persists parsed lyrics without storing source URLs, credentials or raw provider responses.
    pub fn save_lyrics_cache(&self, cached: &CachedLyrics) -> StorageResult<()> {
        if cached.source.trim().is_empty()
            || cached.source.len() > 64
            || cached.lines.len() > 5_000
            || cached.lines.iter().any(|line| {
                line.text.len() > 16_384
                    || line.words.len() > 1_000
                    || line.words.iter().any(|word| word.text.len() > 4_096)
            })
        {
            return Err(StorageError::InvalidValue(
                "lyrics cache entry exceeds supported limits",
            ));
        }
        let lines = cached
            .lines
            .iter()
            .map(|line| {
                serde_json::json!({
                    "start_ms": line.start_ms,
                    "text": line.text,
                    "words": line.words.iter().map(|word| serde_json::json!({
                        "start_ms": word.start_ms,
                        "end_ms": word.end_ms,
                        "text": word.text,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>();
        let serialized = serde_json::to_string(&lines)
            .map_err(|_| StorageError::InvalidValue("could not serialize lyrics cache"))?;
        if serialized.len() > 4 * 1024 * 1024 {
            return Err(StorageError::InvalidValue(
                "lyrics cache entry exceeds 4 MiB",
            ));
        }
        self.connection.execute(
            "INSERT INTO rust_lyrics_cache(track_id,source,lines_json,fetched_at_ms) VALUES(?1,?2,?3,?4)
             ON CONFLICT(track_id) DO UPDATE SET source=excluded.source,lines_json=excluded.lines_json,fetched_at_ms=excluded.fetched_at_ms",
            params![cached.track_id.0, cached.source, serialized, to_sqlite_int(cached.fetched_at_ms, "lyrics cache timestamp")?],
        )?;
        Ok(())
    }

    pub fn load_lyrics_cache(&self, track_id: &TrackId) -> StorageResult<Option<CachedLyrics>> {
        let stored: Option<(String, String, i64)> = self
            .connection
            .query_row(
                "SELECT source,lines_json,fetched_at_ms FROM rust_lyrics_cache WHERE track_id=?1",
                [&track_id.0],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((source, serialized, fetched_at_ms)) = stored else {
            return Ok(None);
        };
        let values: Vec<serde_json::Value> = serde_json::from_str(&serialized)
            .map_err(|_| StorageError::InvalidValue("stored lyrics cache is malformed"))?;
        let mut lines = Vec::with_capacity(values.len());
        for value in values {
            let start_ms = value
                .get("start_ms")
                .and_then(serde_json::Value::as_u64)
                .ok_or(StorageError::InvalidValue(
                    "stored lyric line timestamp is invalid",
                ))?;
            let text = value
                .get("text")
                .and_then(serde_json::Value::as_str)
                .ok_or(StorageError::InvalidValue(
                    "stored lyric line text is invalid",
                ))?
                .to_owned();
            let words = value
                .get("words")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .map(|word| {
                    Ok(LyricWord {
                        start_ms: word
                            .get("start_ms")
                            .and_then(serde_json::Value::as_u64)
                            .ok_or(StorageError::InvalidValue(
                                "stored lyric word start is invalid",
                            ))?,
                        end_ms: word
                            .get("end_ms")
                            .and_then(serde_json::Value::as_u64)
                            .ok_or(StorageError::InvalidValue(
                                "stored lyric word end is invalid",
                            ))?,
                        text: word
                            .get("text")
                            .and_then(serde_json::Value::as_str)
                            .ok_or(StorageError::InvalidValue(
                                "stored lyric word text is invalid",
                            ))?
                            .to_owned(),
                    })
                })
                .collect::<StorageResult<Vec<_>>>()?;
            lines.push(LyricLine {
                start_ms,
                text,
                words,
            });
        }
        Ok(Some(CachedLyrics {
            track_id: track_id.clone(),
            source,
            lines,
            fetched_at_ms: u64::try_from(fetched_at_ms).map_err(|_| {
                StorageError::InvalidValue("stored lyrics cache timestamp is negative")
            })?,
        }))
    }

    pub fn remove_lyrics_cache(&self, track_id: &TrackId) -> StorageResult<bool> {
        Ok(self.connection.execute(
            "DELETE FROM rust_lyrics_cache WHERE track_id=?1",
            [&track_id.0],
        )? > 0)
    }

    /// Stores a stable local source locator separately from display metadata.
    /// Content URIs are persisted verbatim; signed provider stream URLs are not accepted.
    pub fn save_track_source(&self, source: &TrackSource) -> StorageResult<()> {
        let valid = match source.source_type.as_str() {
            "content_uri" => source.uri.starts_with("content://"),
            "file_path" => !source.uri.trim().is_empty(),
            _ => false,
        };
        if !valid {
            return Err(StorageError::InvalidValue("invalid local track source"));
        }
        self.connection.execute(
            "INSERT INTO rust_track_sources(track_id,uri,source_type) VALUES(?1,?2,?3)
             ON CONFLICT(track_id) DO UPDATE SET uri=excluded.uri,source_type=excluded.source_type",
            params![source.track_id.0, source.uri, source.source_type],
        )?;
        Ok(())
    }

    pub fn load_track_source(&self, track_id: &TrackId) -> StorageResult<Option<TrackSource>> {
        Ok(self
            .connection
            .query_row(
                "SELECT uri,source_type FROM rust_track_sources WHERE track_id=?1",
                [&track_id.0],
                |row| {
                    Ok(TrackSource {
                        track_id: track_id.clone(),
                        uri: row.get(0)?,
                        source_type: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn load_track_metadata(
        &self,
        track_id: &TrackId,
    ) -> StorageResult<Option<TrackProviderMetadata>> {
        Ok(self
            .connection
            .query_row(
                "SELECT artist_id,artists_json,album_id,is_video,is_video_origin,set_video_id,local_date_added_seconds
             FROM rust_track_metadata WHERE track_id=?1",
                [&track_id.0],
                |row| {
                    Ok(TrackProviderMetadata {
                        track_id: track_id.clone(),
                        artist_id: row.get(0)?,
                        artists_json: row.get(1)?,
                        album_id: row.get(2)?,
                        is_video: row.get(3)?,
                        is_video_origin: row.get(4)?,
                        set_video_id: row.get(5)?,
                        local_date_added_seconds: row
                            .get::<_, Option<i64>>(6)?
                            .map(|value| value.max(0) as u64),
                    })
                },
            )
            .optional()?)
    }

    pub fn save_track_metadata(&self, metadata: &TrackProviderMetadata) -> StorageResult<()> {
        let added_at = metadata
            .local_date_added_seconds
            .map(i64::try_from)
            .transpose()
            .map_err(|_| {
                StorageError::InvalidValue("track added timestamp exceeds SQLite integer range")
            })?;
        self.connection.execute(
            "INSERT INTO rust_track_metadata(track_id,artist_id,artists_json,album_id,is_video,is_video_origin,set_video_id,local_date_added_seconds)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(track_id) DO UPDATE SET artist_id=excluded.artist_id,artists_json=excluded.artists_json,
               album_id=excluded.album_id,is_video=excluded.is_video,is_video_origin=excluded.is_video_origin,
               set_video_id=excluded.set_video_id,
               local_date_added_seconds=COALESCE(excluded.local_date_added_seconds,rust_track_metadata.local_date_added_seconds)",
            params![metadata.track_id.0, metadata.artist_id, metadata.artists_json, metadata.album_id,
                metadata.is_video, metadata.is_video_origin, metadata.set_video_id, added_at],
        )?;
        Ok(())
    }

    /// Persists the source's real added timestamp without overwriting provider metadata.
    pub fn save_track_added_at(
        &self,
        track_id: &TrackId,
        added_at_seconds: u64,
    ) -> StorageResult<()> {
        let added_at_seconds = i64::try_from(added_at_seconds).map_err(|_| {
            StorageError::InvalidValue("track added timestamp exceeds SQLite integer range")
        })?;
        self.connection.execute(
            "INSERT INTO rust_track_metadata(track_id,local_date_added_seconds) VALUES(?1,?2)
             ON CONFLICT(track_id) DO UPDATE SET local_date_added_seconds=excluded.local_date_added_seconds",
            params![track_id.0, added_at_seconds],
        )?;
        Ok(())
    }

    pub fn load_library(&self) -> StorageResult<MusicLibrary> {
        let mut statement = self.connection.prepare("SELECT track_id,title,artist,album,duration_ms,artwork_url FROM tracks ORDER BY title COLLATE NOCASE")?;
        let rows = statement.query_map([], |row| {
            let duration: Option<i64> = row.get(4)?;
            Ok(Track {
                id: TrackId(row.get(0)?),
                title: row.get(1)?,
                artist: row.get(2)?,
                album: row.get(3)?,
                duration_ms: duration.map(|value| value as u64),
                artwork_url: row.get(5)?,
            })
        })?;
        let mut library = MusicLibrary::default();
        for row in rows {
            library.upsert(row?);
        }
        Ok(library)
    }

    pub fn load_track(&self, track_id: &TrackId) -> StorageResult<Option<Track>> {
        Ok(self.connection.query_row(
            "SELECT track_id,title,artist,album,duration_ms,artwork_url FROM tracks WHERE track_id=?1",
            [&track_id.0],
            track_from_row,
        ).optional()?)
    }

    pub fn create_playlist(&self, name: &str) -> StorageResult<i64> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidValue("playlist name cannot be empty"));
        }
        self.connection
            .execute(
                "INSERT INTO rust_playlists(name,created_at_ms,updated_at_ms) VALUES(?1,unixepoch('subsec')*1000,unixepoch('subsec')*1000)",
                [name],
            )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// Renames a device playlist without changing its identity or track order.
    pub fn rename_playlist(&self, playlist_id: i64, name: &str) -> StorageResult<bool> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StorageError::InvalidValue("playlist name cannot be empty"));
        }
        let updated = self.connection.execute(
            "UPDATE rust_playlists SET name=?1,updated_at_ms=unixepoch('subsec')*1000 WHERE id=?2",
            params![name, playlist_id],
        )?;
        Ok(updated > 0)
    }

    /// Moves one playlist occurrence to another zero-based position.
    /// Duplicate tracks are supported: the occurrence at `from` is moved, not
    /// every row sharing its track id.
    pub fn move_playlist_track(
        &self,
        playlist_id: i64,
        from: usize,
        to: usize,
    ) -> StorageResult<bool> {
        let tx = self.connection.unchecked_transaction()?;
        let mut statement = tx.prepare(
            "SELECT track_id FROM rust_playlist_tracks WHERE playlist_id=?1 ORDER BY position",
        )?;
        let mut tracks = statement
            .query_map([playlist_id], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        if from >= tracks.len() || to >= tracks.len() {
            return Ok(false);
        }
        if from == to {
            return Ok(true);
        }
        let moved = tracks.remove(from);
        tracks.insert(to, moved);
        tx.execute(
            "DELETE FROM rust_playlist_tracks WHERE playlist_id=?1",
            [playlist_id],
        )?;
        for (position, track_id) in tracks.iter().enumerate() {
            tx.execute(
                "INSERT INTO rust_playlist_tracks(playlist_id,track_id,position) VALUES(?1,?2,?3)",
                params![playlist_id, track_id, position as i64],
            )?;
        }
        tx.execute(
            "UPDATE rust_playlists SET updated_at_ms=unixepoch('subsec')*1000 WHERE id=?1",
            [playlist_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Removes one zero-based playlist occurrence, including when duplicate
    /// track IDs are present, and compacts the remaining positions.
    pub fn remove_playlist_track_at(&self, playlist_id: i64, index: usize) -> StorageResult<bool> {
        let tx = self.connection.unchecked_transaction()?;
        let mut statement = tx.prepare(
            "SELECT track_id FROM rust_playlist_tracks WHERE playlist_id=?1 ORDER BY position",
        )?;
        let mut tracks = statement
            .query_map([playlist_id], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        if index >= tracks.len() {
            return Ok(false);
        }
        tracks.remove(index);
        tx.execute(
            "DELETE FROM rust_playlist_tracks WHERE playlist_id=?1",
            [playlist_id],
        )?;
        for (position, track_id) in tracks.iter().enumerate() {
            tx.execute(
                "INSERT INTO rust_playlist_tracks(playlist_id,track_id,position) VALUES(?1,?2,?3)",
                params![playlist_id, track_id, position as i64],
            )?;
        }
        tx.execute(
            "UPDATE rust_playlists SET updated_at_ms=unixepoch('subsec')*1000 WHERE id=?1",
            [playlist_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn add_to_playlist(&self, playlist_id: i64, track_id: &TrackId) -> StorageResult<()> {
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM tracks WHERE track_id=?1)",
            [&track_id.0],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(StorageError::InvalidValue(
                "track must be saved before adding it to a playlist",
            ));
        }
        let position: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(position)+1,0) FROM rust_playlist_tracks WHERE playlist_id=?1",
            [playlist_id],
            |row| row.get(0),
        )?;
        self.connection.execute(
            "INSERT INTO rust_playlist_tracks(playlist_id,track_id,position) VALUES(?1,?2,?3)",
            params![playlist_id, track_id.0, position],
        )?;
        self.connection.execute(
            "UPDATE rust_playlists SET updated_at_ms=unixepoch('subsec')*1000 WHERE id=?1",
            [playlist_id],
        )?;
        Ok(())
    }

    pub fn remove_from_playlist(
        &self,
        playlist_id: i64,
        track_id: &TrackId,
    ) -> StorageResult<bool> {
        let removed = self.connection.execute(
            "DELETE FROM rust_playlist_tracks WHERE rowid=(SELECT rowid FROM rust_playlist_tracks WHERE playlist_id=?1 AND track_id=?2 ORDER BY position LIMIT 1)",
            params![playlist_id, track_id.0],
        )?;
        if removed > 0 {
            self.connection.execute(
                "UPDATE rust_playlists SET updated_at_ms=unixepoch('subsec')*1000 WHERE id=?1",
                [playlist_id],
            )?;
        }
        Ok(removed > 0)
    }

    pub fn delete_playlist(&self, playlist_id: i64) -> StorageResult<bool> {
        let removed = self
            .connection
            .execute("DELETE FROM rust_playlists WHERE id=?1", [playlist_id])?;
        Ok(removed > 0)
    }

    pub fn load_playlist(&self, playlist_id: i64) -> StorageResult<Option<Playlist>> {
        let name: Option<String> = self
            .connection
            .query_row(
                "SELECT name FROM rust_playlists WHERE id=?1",
                [playlist_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(name) = name else {
            return Ok(None);
        };
        let mut statement = self.connection.prepare(
            "SELECT track_id FROM rust_playlist_tracks WHERE playlist_id=?1 ORDER BY position",
        )?;
        let ids = statement
            .query_map([playlist_id], |row| Ok(TrackId(row.get(0)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(Playlist {
            id: playlist_id,
            name,
            track_ids: ids,
        }))
    }

    pub fn list_playlists(&self) -> StorageResult<Vec<Playlist>> {
        let mut statement = self
            .connection
            .prepare("SELECT id FROM rust_playlists ORDER BY updated_at_ms DESC,id DESC")?;
        let ids = statement
            .query_map([], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        ids.into_iter()
            .filter_map(|id| match self.load_playlist(id) {
                Ok(Some(playlist)) => Some(Ok(playlist)),
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            })
            .collect()
    }

    pub fn save_smart_playlist(&self, definition: &SmartPlaylistDefinition) -> StorageResult<()> {
        SmartPlaylistEngine::validate(definition)
            .map_err(|_| StorageError::InvalidValue("invalid smart playlist definition"))?;
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM rust_smart_playlists WHERE id=?1)",
            [&definition.id],
            |row| row.get(0),
        )?;
        if !exists {
            let count: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM rust_smart_playlists",
                [],
                |row| row.get(0),
            )?;
            if count >= SmartPlaylistEngine::MAX_PLAYLISTS as i64 {
                return Err(StorageError::InvalidValue("smart playlist limit reached"));
            }
        }
        let serialized = serde_json::to_string(definition)
            .map_err(|_| StorageError::InvalidValue("could not serialize smart playlist"))?;
        self.connection.execute(
            "INSERT INTO rust_smart_playlists(id,definition_json,updated_at_ms) VALUES(?1,?2,unixepoch('subsec')*1000)
             ON CONFLICT(id) DO UPDATE SET definition_json=excluded.definition_json,updated_at_ms=excluded.updated_at_ms",
            params![definition.id, serialized],
        )?;
        Ok(())
    }

    pub fn load_smart_playlists(&self) -> StorageResult<Vec<SmartPlaylistDefinition>> {
        let mut statement = self.connection.prepare(
            "SELECT definition_json FROM rust_smart_playlists ORDER BY updated_at_ms DESC,id",
        )?;
        let serialized = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        serialized
            .into_iter()
            .map(|value| {
                let definition: SmartPlaylistDefinition =
                    serde_json::from_str(&value).map_err(|_| {
                        StorageError::InvalidValue("stored smart playlist is malformed")
                    })?;
                SmartPlaylistEngine::validate(&definition)
                    .map_err(|_| StorageError::InvalidValue("stored smart playlist is invalid"))?;
                Ok(definition)
            })
            .collect()
    }

    pub fn delete_smart_playlist(&self, id: &str) -> StorageResult<bool> {
        let deleted = self
            .connection
            .execute("DELETE FROM rust_smart_playlists WHERE id=?1", [id])?;
        Ok(deleted > 0)
    }

    pub fn set_favorite(
        &self,
        track_id: &TrackId,
        favorite: bool,
        timestamp_ms: u64,
    ) -> StorageResult<()> {
        if favorite {
            self.connection.execute(
                "INSERT INTO rust_favorites(track_id,added_at_ms) VALUES(?1,?2)
                 ON CONFLICT(track_id) DO UPDATE SET added_at_ms=excluded.added_at_ms",
                params![
                    track_id.0,
                    to_sqlite_int(timestamp_ms, "favorite timestamp")?
                ],
            )?;
        } else {
            self.connection.execute(
                "DELETE FROM rust_favorites WHERE track_id=?1",
                [&track_id.0],
            )?;
        }
        Ok(())
    }

    pub fn is_favorite(&self, track_id: &TrackId) -> StorageResult<bool> {
        Ok(self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM rust_favorites WHERE track_id=?1)",
            [&track_id.0],
            |row| row.get(0),
        )?)
    }

    pub fn load_favorites(&self) -> StorageResult<Vec<Track>> {
        let mut statement = self.connection.prepare(
            "SELECT t.track_id,t.title,t.artist,t.album,t.duration_ms,t.artwork_url
             FROM tracks t JOIN rust_favorites f ON f.track_id=t.track_id
             ORDER BY f.added_at_ms DESC",
        )?;
        let rows = statement.query_map([], track_from_row)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn record_play(&self, track_id: &TrackId, timestamp_ms: u64) -> StorageResult<()> {
        let timestamp = to_sqlite_int(timestamp_ms, "history timestamp")?;
        self.connection.execute(
            "INSERT INTO rust_history(track_id,last_played_at_ms,play_count) VALUES(?1,?2,1)
             ON CONFLICT(track_id) DO UPDATE SET last_played_at_ms=excluded.last_played_at_ms,
             play_count=MIN(rust_history.play_count+1,2147483647)",
            params![track_id.0, timestamp],
        )?;
        Ok(())
    }

    pub fn load_history(&self, limit: usize) -> StorageResult<Vec<(Track, HistoryRecord)>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.connection.prepare(
            "SELECT t.track_id,t.title,t.artist,t.album,t.duration_ms,t.artwork_url,h.last_played_at_ms,h.play_count
             FROM rust_history h JOIN tracks t ON t.track_id=h.track_id
             ORDER BY h.last_played_at_ms DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit], |row| {
            let track = track_from_row(row)?;
            let history = HistoryRecord {
                track_id: track.id.clone(),
                last_played_at_ms: row.get::<_, i64>(6)?.max(0) as u64,
                play_count: row.get::<_, i64>(7)?.max(1) as u32,
            };
            Ok((track, history))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn record_search_entity(&self, entry: &SearchHistoryRecord) -> StorageResult<()> {
        self.connection.execute(
            "INSERT INTO rust_search_history(id,title,subtitle,artwork_url,entity_type,timestamp_ms)
             VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(id) DO UPDATE SET title=excluded.title,subtitle=excluded.subtitle,
             artwork_url=excluded.artwork_url,entity_type=excluded.entity_type,timestamp_ms=excluded.timestamp_ms",
            params![entry.id, entry.title, entry.subtitle, entry.artwork_url, entry.entity_type,
                to_sqlite_int(entry.timestamp_ms, "search timestamp")?],
        )?;
        self.connection.execute(
            "DELETE FROM rust_search_history WHERE id NOT IN
             (SELECT id FROM rust_search_history ORDER BY timestamp_ms DESC LIMIT 20)",
            [],
        )?;
        Ok(())
    }

    pub fn load_search_history(&self) -> StorageResult<Vec<SearchHistoryRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT id,title,subtitle,artwork_url,entity_type,timestamp_ms
             FROM rust_search_history ORDER BY timestamp_ms DESC LIMIT 20",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(SearchHistoryRecord {
                id: row.get(0)?,
                title: row.get(1)?,
                subtitle: row.get(2)?,
                artwork_url: row.get(3)?,
                entity_type: row.get(4)?,
                timestamp_ms: row.get::<_, i64>(5)?.max(0) as u64,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn remove_search_entity(&self, id: &str) -> StorageResult<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM rust_search_history WHERE id=?1", [id])?
            > 0)
    }

    pub fn clear_search_history(&self) -> StorageResult<()> {
        self.connection
            .execute("DELETE FROM rust_search_history", [])?;
        self.connection
            .execute("DELETE FROM rust_search_queries", [])?;
        Ok(())
    }

    /// Imports the two JSON values stored in `shared_prefs/audify_settings.xml`.
    /// The XML file is read by the Android adapter; parsing and persistence stay in Rust.
    /// A missing file is not marked complete, so a later startup can still import it.
    pub fn import_legacy_search_preferences_xml(&self, xml: Option<&str>) -> StorageResult<bool> {
        let Some(xml) = xml else { return Ok(false) };
        let imported: Option<String> = self
            .connection
            .query_row(
                "SELECT value FROM rust_schema_meta WHERE key='search_preferences_import'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if imported.as_deref() == Some("complete") {
            return Ok(false);
        }

        let history_json = shared_pref_string(xml, "search_history").unwrap_or_else(|| "[]".into());
        let addon_json =
            shared_pref_string(xml, "addon_search_history").unwrap_or_else(|| "[]".into());
        let history: serde_json::Value = serde_json::from_str(&history_json)
            .map_err(|_| StorageError::InvalidValue("legacy search history JSON is invalid"))?;
        let addon: serde_json::Value = serde_json::from_str(&addon_json).map_err(|_| {
            StorageError::InvalidValue("legacy addon search history JSON is invalid")
        })?;
        let history = history.as_array().ok_or(StorageError::InvalidValue(
            "legacy search history must be a JSON array",
        ))?;
        let addon = addon.as_array().ok_or(StorageError::InvalidValue(
            "legacy addon search history must be a JSON array",
        ))?;

        let mut seen_entities = std::collections::HashSet::new();
        let mut entities = Vec::new();
        for value in history {
            let Some(id) = value.get("id").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let normalized_id = id.to_lowercase();
            if id.trim().is_empty() || !seen_entities.insert(normalized_id) {
                continue;
            }
            let mut entity_type = value
                .get("entityType")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("TRACK")
                .to_owned();
            if entity_type == "TRACK" && id.starts_with("MPSPP") {
                entity_type = "OTHER".into();
            }
            entities.push(SearchHistoryRecord {
                id: id.to_owned(),
                title: value
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                subtitle: value
                    .get("subtitle")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                artwork_url: value
                    .get("artworkUrl")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                entity_type,
                timestamp_ms: value
                    .get("timestamp")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
            });
            if entities.len() == 20 {
                break;
            }
        }

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| {
                duration.as_millis().min(u64::MAX as u128) as u64
            });
        let mut seen_queries = std::collections::HashSet::new();
        let mut queries = Vec::new();
        for value in addon {
            let Some(query) = value.as_str().map(str::trim) else {
                continue;
            };
            if query.is_empty() || !seen_queries.insert(query.to_lowercase()) {
                continue;
            }
            queries.push(query.to_owned());
            if queries.len() == 20 {
                break;
            }
        }

        let tx = self.connection.unchecked_transaction()?;
        for entity in entities {
            tx.execute(
                "INSERT OR IGNORE INTO rust_search_history(id,title,subtitle,artwork_url,entity_type,timestamp_ms)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![entity.id, entity.title, entity.subtitle, entity.artwork_url,
                    entity.entity_type, to_sqlite_int(entity.timestamp_ms, "legacy search timestamp")?],
            )?;
        }
        for (index, query) in queries.into_iter().enumerate() {
            let timestamp = now.saturating_sub(index as u64);
            tx.execute(
                "INSERT OR IGNORE INTO rust_search_queries(query,timestamp_ms) VALUES(?1,?2)",
                params![query, to_sqlite_int(timestamp, "legacy query timestamp")?],
            )?;
        }
        tx.execute(
            "INSERT INTO rust_schema_meta(key,value) VALUES('search_preferences_import','complete')
             ON CONFLICT(key) DO UPDATE SET value='complete'",
            [],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Imports primitive values from Android's `audify_settings.xml` into the
    /// Rust settings table. Encrypted auth/session material is not copied here.
    pub fn import_legacy_settings_preferences_xml(&self, xml: Option<&str>) -> StorageResult<bool> {
        let Some(xml) = xml else { return Ok(false) };
        let imported: Option<String> = self
            .connection
            .query_row(
                "SELECT value FROM rust_schema_meta WHERE key='settings_preferences_import'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if imported.as_deref() == Some("complete") {
            return Ok(false);
        }

        let entries = parse_android_shared_preferences(xml);
        let tx = self.connection.unchecked_transaction()?;
        for (key, value) in entries {
            if key == "search_history"
                || key == "addon_search_history"
                || is_sensitive_preference_key(&key)
            {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO settings(key,value) VALUES(?1,?2)",
                params![key, value],
            )?;
        }
        tx.execute(
            "INSERT INTO rust_schema_meta(key,value) VALUES('settings_preferences_import','complete')
             ON CONFLICT(key) DO UPDATE SET value='complete'", [],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn record_search_query(&self, query: &str, timestamp_ms: u64) -> StorageResult<()> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(());
        }
        self.connection.execute(
            "INSERT INTO rust_search_queries(query,timestamp_ms) VALUES(?1,?2)
             ON CONFLICT(query) DO UPDATE SET timestamp_ms=excluded.timestamp_ms",
            params![query, to_sqlite_int(timestamp_ms, "query timestamp")?],
        )?;
        self.connection.execute(
            "DELETE FROM rust_search_queries WHERE query NOT IN
             (SELECT query FROM rust_search_queries ORDER BY timestamp_ms DESC LIMIT 20)",
            [],
        )?;
        Ok(())
    }

    pub fn load_search_queries(&self) -> StorageResult<Vec<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT query FROM rust_search_queries ORDER BY timestamp_ms DESC LIMIT 20")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn save_playback_state(&self, state: &PersistedPlaybackState) -> StorageResult<()> {
        self.connection.execute(
            "INSERT INTO rust_playback_state(singleton,track_id,position_ms,repeat_mode,shuffle_enabled,playback_speed,updated_at_ms)
             VALUES(1,?1,?2,?3,?4,?5,?6)
             ON CONFLICT(singleton) DO UPDATE SET track_id=excluded.track_id,position_ms=excluded.position_ms,
             repeat_mode=excluded.repeat_mode,shuffle_enabled=excluded.shuffle_enabled,
             playback_speed=excluded.playback_speed,updated_at_ms=excluded.updated_at_ms",
            params![state.track_id.as_ref().map(|id| id.0.as_str()),
                to_sqlite_int(state.position_ms, "playback position")?, state.repeat_mode,
                state.shuffle_enabled, state.playback_speed,
                to_sqlite_int(state.updated_at_ms, "playback timestamp")?],
        )?;
        Ok(())
    }

    pub fn load_playback_state(&self) -> StorageResult<Option<PersistedPlaybackState>> {
        Ok(self.connection.query_row(
            "SELECT track_id,position_ms,repeat_mode,shuffle_enabled,playback_speed,updated_at_ms
             FROM rust_playback_state WHERE singleton=1",
            [], |row| Ok(PersistedPlaybackState {
                track_id: row.get::<_, Option<String>>(0)?.map(TrackId),
                position_ms: row.get::<_, i64>(1)?.max(0) as u64,
                repeat_mode: row.get(2)?, shuffle_enabled: row.get(3)?,
                playback_speed: row.get(4)?, updated_at_ms: row.get::<_, i64>(5)?.max(0) as u64,
            }),
        ).optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> StorageResult<()> {
        self.connection.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> StorageResult<Option<String>> {
        Ok(self
            .connection
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    /// One-time, transactional conversion of the Android SharedPreferences JSON
    /// into the Rust-owned settings key. The legacy key is deliberately retained.
    /// Existing Rust entries win on a per-track basis; legacy-only tracks are merged.
    pub fn migrate_legacy_skip_segments_setting(&self) -> StorageResult<bool> {
        let tx = self.connection.unchecked_transaction()?;
        let migrated: Option<String> = tx
            .query_row(
                "SELECT value FROM rust_schema_meta WHERE key='skip_segments_preferences_migration'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if migrated.as_deref() == Some("complete") {
            return Ok(false);
        }

        let legacy_raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key='skip_segments_by_track'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let rust_raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key='rust_skip_segments_v1'",
                [],
                |row| row.get(0),
            )
            .optional()?;

        let had_rust_setting = rust_raw.is_some();
        let mut rust_map = match rust_raw {
            Some(raw) => serde_json::from_str::<serde_json::Value>(&raw)
                .map_err(|_| {
                    StorageError::InvalidValue("Rust skip-range settings contain malformed JSON")
                })?
                .as_object()
                .cloned()
                .ok_or(StorageError::InvalidValue(
                    "Rust skip-range settings must be a JSON object",
                ))?,
            None => serde_json::Map::new(),
        };

        if let Some(raw) = legacy_raw {
            let legacy = serde_json::from_str::<serde_json::Value>(&raw).map_err(|_| {
                StorageError::InvalidValue("legacy skip-range settings contain malformed JSON")
            })?;
            let legacy_map = legacy.as_object().ok_or(StorageError::InvalidValue(
                "legacy skip-range settings must be a JSON object",
            ))?;
            for (track_id, raw_ranges) in legacy_map {
                if rust_map.contains_key(track_id) {
                    continue;
                }
                let Some(ranges) = raw_ranges.as_array() else {
                    continue;
                };
                let parsed = ranges
                    .iter()
                    .filter_map(|pair| {
                        let pair = pair.as_array()?;
                        if pair.len() < 2 {
                            return None;
                        }
                        Some(SkipSegment {
                            start_ms: pair[0].as_u64()?,
                            end_ms: pair[1].as_u64()?,
                        })
                    })
                    .collect::<Vec<_>>();
                let normalized = normalize_skip_segments(&parsed)
                    .into_iter()
                    .take(MAX_SKIP_SEGMENTS_PER_TRACK)
                    .map(|range| {
                        serde_json::Value::Array(vec![range.start_ms.into(), range.end_ms.into()])
                    })
                    .collect::<Vec<_>>();
                if !normalized.is_empty() {
                    rust_map.insert(track_id.clone(), serde_json::Value::Array(normalized));
                }
            }
        }

        if !rust_map.is_empty() || had_rust_setting {
            tx.execute(
                "INSERT INTO settings(key,value) VALUES('rust_skip_segments_v1',?1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [serde_json::Value::Object(rust_map).to_string()],
            )?;
        }
        tx.execute(
            "INSERT INTO rust_schema_meta(key,value) VALUES('skip_segments_preferences_migration','complete')
             ON CONFLICT(key) DO UPDATE SET value='complete'",
            [],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn save_download(&self, record: &DownloadRecord) -> StorageResult<()> {
        let downloaded = i64::try_from(record.bytes_downloaded).map_err(|_| {
            StorageError::InvalidValue("download byte count exceeds SQLite integer range")
        })?;
        let total = record
            .total_bytes
            .map(|value| {
                i64::try_from(value).map_err(|_| {
                    StorageError::InvalidValue("total byte count exceeds SQLite integer range")
                })
            })
            .transpose()?;
        self.connection.execute("INSERT INTO downloads(track_id,destination,state,bytes_downloaded,total_bytes) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(track_id) DO UPDATE SET destination=excluded.destination,state=excluded.state,bytes_downloaded=excluded.bytes_downloaded,total_bytes=excluded.total_bytes", params![record.track_id.0, record.destination, record.state, downloaded, total])?;
        Ok(())
    }

    pub fn load_download(&self, track_id: &TrackId) -> StorageResult<Option<DownloadRecord>> {
        Ok(self.connection.query_row("SELECT destination,state,bytes_downloaded,total_bytes FROM downloads WHERE track_id=?1", [&track_id.0], |row| Ok(DownloadRecord { track_id: track_id.clone(), destination: row.get(0)?, state: row.get(1)?, bytes_downloaded: row.get::<_,i64>(2)? as u64, total_bytes: row.get::<_,Option<i64>>(3)?.map(|value| value as u64) })).optional()?)
    }

    pub fn list_downloads(&self) -> StorageResult<Vec<DownloadRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT track_id,destination,state,bytes_downloaded,total_bytes FROM downloads ORDER BY track_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(DownloadRecord {
                track_id: TrackId(row.get(0)?),
                destination: row.get(1)?,
                state: row.get(2)?,
                bytes_downloaded: row.get::<_, i64>(3)?.max(0) as u64,
                total_bytes: row
                    .get::<_, Option<i64>>(4)?
                    .map(|value| value.max(0) as u64),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn remove_download(&self, track_id: &TrackId) -> StorageResult<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM downloads WHERE track_id=?1", [&track_id.0])?
            > 0)
    }
}

fn android_data_directory(internal_data_path: &Path) -> std::path::PathBuf {
    if internal_data_path
        .file_name()
        .is_some_and(|name| name == "files")
    {
        internal_data_path
            .parent()
            .unwrap_or(internal_data_path)
            .to_path_buf()
    } else {
        internal_data_path.to_path_buf()
    }
}

fn to_sqlite_int(value: u64, label: &'static str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::InvalidValue(label))
}

fn shared_pref_string(xml: &str, key: &str) -> Option<String> {
    for (start, _) in xml.match_indices("<string") {
        let open_end = start + xml[start..].find('>')?;
        let attributes = &xml[start..=open_end];
        let double_quoted = format!("name=\"{key}\"");
        let single_quoted = format!("name='{key}'");
        if !attributes.contains(&double_quoted) && !attributes.contains(&single_quoted) {
            continue;
        }
        let content_start = open_end + 1;
        let content_end = content_start + xml[content_start..].find("</string>")?;
        let mut value = xml[content_start..content_end].to_owned();
        value = value
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&");
        return Some(value);
    }
    None
}

fn xml_attribute(tag: &str, name: &str) -> Option<String> {
    let marker = format!("{name}=\"");
    let start = tag.find(&marker)? + marker.len();
    let end = start + tag[start..].find('"')?;
    Some(decode_xml_entities(&tag[start..end]))
}

fn decode_xml_entities(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn parse_android_shared_preferences(xml: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for tag in ["string", "boolean", "int", "long", "float"] {
        let prefix = format!("<{tag} ");
        let closing = format!("</{tag}>");
        for (start, _) in xml.match_indices(&prefix) {
            let Some(relative_end) = xml[start..].find('>') else {
                continue;
            };
            let open_end = start + relative_end;
            let attributes = &xml[start..=open_end];
            let Some(key) = xml_attribute(attributes, "name") else {
                continue;
            };
            let value = if tag == "string" {
                let content_start = open_end + 1;
                let content_end = if attributes.ends_with("/>") {
                    content_start
                } else {
                    let Some(relative_close) = xml[content_start..].find(&closing) else {
                        continue;
                    };
                    content_start + relative_close
                };
                decode_xml_entities(&xml[content_start..content_end])
            } else {
                let Some(value) = xml_attribute(attributes, "value") else {
                    continue;
                };
                value
            };
            entries.push((key, value));
        }
    }
    for (start, _) in xml.match_indices("<set ") {
        let Some(relative_end) = xml[start..].find('>') else {
            continue;
        };
        let open_end = start + relative_end;
        let attributes = &xml[start..=open_end];
        let Some(key) = xml_attribute(attributes, "name") else {
            continue;
        };
        if attributes.ends_with("/>") {
            entries.push((key, "[]".into()));
            continue;
        }
        let content_start = open_end + 1;
        let Some(relative_close) = xml[content_start..].find("</set>") else {
            continue;
        };
        let content = &xml[content_start..content_start + relative_close];
        let mut values = Vec::new();
        for (item_start, _) in content.match_indices("<string>") {
            let value_start = item_start + "<string>".len();
            let Some(relative_item_end) = content[value_start..].find("</string>") else {
                continue;
            };
            values.push(decode_xml_entities(
                &content[value_start..value_start + relative_item_end],
            ));
        }
        if let Ok(serialized) = serde_json::to_string(&values) {
            entries.push((key, serialized));
        }
    }
    entries
}

fn is_sensitive_preference_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "token",
        "cookie",
        "password",
        "secret",
        "credential",
        "authorization",
        "oauth",
        "session",
        "api_key",
        "access_key",
    ]
    .iter()
    .any(|sensitive| key.contains(sensitive))
}

fn track_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
    let duration: Option<i64> = row.get(4)?;
    Ok(Track {
        id: TrackId(row.get(0)?),
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        duration_ms: duration.map(|value| value.max(0) as u64),
        artwork_url: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track() -> Track {
        Track {
            id: TrackId("local:track-1".into()),
            title: "Night Drive".into(),
            artist: "Example Artist".into(),
            album: Some("After Dark".into()),
            duration_ms: Some(215_000),
            artwork_url: Some("https://example.invalid/cover.jpg".into()),
        }
    }

    #[test]
    fn library_round_trips_through_sqlite() {
        let db = AudifyDatabase::in_memory().unwrap();
        db.save_track(&sample_track()).unwrap();
        let library = db.load_library().unwrap();
        assert_eq!(library.tracks(), &[sample_track()]);
    }

    #[test]
    fn lyrics_cache_round_trips_line_and_word_timing_and_updates_source() {
        let db = AudifyDatabase::in_memory().unwrap();
        let track = sample_track();
        db.save_track(&track).unwrap();
        let cached = CachedLyrics {
            track_id: track.id.clone(),
            source: "lrc.red".into(),
            lines: vec![LyricLine {
                start_ms: 1_000,
                text: "Hello world".into(),
                words: vec![
                    LyricWord {
                        start_ms: 1_000,
                        end_ms: 1_350,
                        text: "Hello".into(),
                    },
                    LyricWord {
                        start_ms: 1_350,
                        end_ms: 1_900,
                        text: "world".into(),
                    },
                ],
            }],
            fetched_at_ms: 1234,
        };
        db.save_lyrics_cache(&cached).unwrap();
        assert_eq!(
            db.load_lyrics_cache(&track.id).unwrap(),
            Some(cached.clone())
        );
        let mut replacement = cached.clone();
        replacement.source = "LRCLIB".into();
        replacement.fetched_at_ms = 2000;
        db.save_lyrics_cache(&replacement).unwrap();
        assert_eq!(db.load_lyrics_cache(&track.id).unwrap(), Some(replacement));
        assert!(db.remove_lyrics_cache(&track.id).unwrap());
        assert!(db.load_lyrics_cache(&track.id).unwrap().is_none());
    }

    #[test]
    fn lyrics_cache_rejects_oversized_and_unknown_track_entries() {
        let db = AudifyDatabase::in_memory().unwrap();
        let missing = CachedLyrics {
            track_id: TrackId("local:missing".into()),
            source: "LRCLIB".into(),
            lines: vec![],
            fetched_at_ms: 1,
        };
        assert!(matches!(
            db.save_lyrics_cache(&missing),
            Err(StorageError::Sqlite(_))
        ));
        let track = sample_track();
        db.save_track(&track).unwrap();
        let oversized = CachedLyrics {
            track_id: track.id,
            source: "LRCLIB".into(),
            lines: vec![LyricLine {
                start_ms: 0,
                text: "x".repeat(16_385),
                words: vec![],
            }],
            fetched_at_ms: 1,
        };
        assert!(matches!(
            db.save_lyrics_cache(&oversized),
            Err(StorageError::InvalidValue(_))
        ));
    }

    #[test]
    fn local_track_added_timestamp_persists_without_clobbering_artist_metadata() {
        let db = AudifyDatabase::in_memory().unwrap();
        let track = sample_track();
        db.save_track(&track).unwrap();
        db.save_track_metadata(&TrackProviderMetadata {
            track_id: track.id.clone(),
            artist_id: Some("artist-1".into()),
            artists_json: Some(r#"[{"name":"Example Artist","browseId":"artist-1"}]"#.into()),
            album_id: Some("album-1".into()),
            is_video: false,
            is_video_origin: false,
            set_video_id: None,
            local_date_added_seconds: None,
        })
        .unwrap();
        db.save_track_added_at(&track.id, 1_700_000_000).unwrap();
        let metadata = db.load_track_metadata(&track.id).unwrap().unwrap();
        assert_eq!(metadata.local_date_added_seconds, Some(1_700_000_000));
        assert_eq!(metadata.artist_id.as_deref(), Some("artist-1"));
        assert_eq!(metadata.album_id.as_deref(), Some("album-1"));
    }

    #[test]
    fn playlist_preserves_track_order_and_identity() {
        let db = AudifyDatabase::in_memory().unwrap();
        let track = sample_track();
        db.save_track(&track).unwrap();
        let id = db.create_playlist("Road trip").unwrap();
        db.add_to_playlist(id, &track.id).unwrap();
        db.add_to_playlist(id, &track.id).unwrap();
        let playlist = db.load_playlist(id).unwrap().unwrap();
        assert_eq!(playlist.name, "Road trip");
        assert_eq!(playlist.track_ids, vec![track.id.clone(), track.id.clone()]);
        assert!(db.remove_from_playlist(id, &track.id).unwrap());
        assert_eq!(db.load_playlist(id).unwrap().unwrap().track_ids.len(), 1);
        assert!(db.delete_playlist(id).unwrap());
        assert!(db.load_playlist(id).unwrap().is_none());
    }

    #[test]
    fn playlist_rename_and_move_preserve_duplicate_occurrence_order() {
        let db = AudifyDatabase::in_memory().unwrap();
        let first = sample_track();
        let second = Track {
            id: TrackId("local:track-2".into()),
            title: "Second track".into(),
            artist: "Example Artist".into(),
            album: None,
            duration_ms: Some(90_000),
            artwork_url: None,
        };
        db.save_track(&first).unwrap();
        db.save_track(&second).unwrap();
        let id = db.create_playlist("Road trip").unwrap();
        db.add_to_playlist(id, &first.id).unwrap();
        db.add_to_playlist(id, &second.id).unwrap();
        db.add_to_playlist(id, &first.id).unwrap();

        assert!(db.rename_playlist(id, "  Night drive  ").unwrap());
        assert!(db.move_playlist_track(id, 2, 0).unwrap());
        let playlist = db.load_playlist(id).unwrap().unwrap();
        assert_eq!(playlist.name, "Night drive");
        assert_eq!(
            playlist.track_ids,
            vec![first.id.clone(), first.id, second.id]
        );
    }

    #[test]
    fn playlist_mutations_validate_names_and_positions() {
        let db = AudifyDatabase::in_memory().unwrap();
        let id = db.create_playlist("Road trip").unwrap();
        assert!(matches!(
            db.rename_playlist(id, "  "),
            Err(StorageError::InvalidValue("playlist name cannot be empty"))
        ));
        assert!(!db.rename_playlist(i64::MAX, "Missing").unwrap());
        assert!(!db.move_playlist_track(id, 0, 0).unwrap());
        assert!(!db.move_playlist_track(id, 1, 0).unwrap());
        assert_eq!(db.load_playlist(id).unwrap().unwrap().name, "Road trip");
    }

    #[test]
    fn smart_playlist_rules_round_trip_independently_from_regular_playlists() {
        let db = AudifyDatabase::in_memory().unwrap();
        let definition = SmartPlaylistDefinition {
            id: "liked-recent".into(),
            title: "Liked recently".into(),
            liked_only: true,
            added_within_days: Some(30),
            included_song_ids: vec!["local:track-1".into()],
            ..SmartPlaylistDefinition::default()
        };
        db.save_smart_playlist(&definition).unwrap();
        assert_eq!(db.load_smart_playlists().unwrap(), vec![definition]);
        assert!(db.delete_smart_playlist("liked-recent").unwrap());
        assert!(db.load_smart_playlists().unwrap().is_empty());
        assert!(!db.delete_smart_playlist("missing").unwrap());
        assert!(db.list_playlists().unwrap().is_empty());
    }

    #[test]
    fn smart_playlist_storage_rejects_invalid_rules() {
        let db = AudifyDatabase::in_memory().unwrap();
        let definition = SmartPlaylistDefinition {
            id: "empty".into(),
            title: "No rules".into(),
            ..SmartPlaylistDefinition::default()
        };
        assert!(matches!(
            db.save_smart_playlist(&definition),
            Err(StorageError::InvalidValue(
                "invalid smart playlist definition"
            ))
        ));
    }

    #[test]
    fn legacy_smart_playlist_preferences_import_once_with_original_json_field_names() {
        let db = AudifyDatabase::in_memory().unwrap();
        let xml = r#"<map><string name="definitions_v1">[{&quot;id&quot;:&quot;liked-mix&quot;,&quot;title&quot;:&quot;Liked Mix&quot;,&quot;likedOnly&quot;:true,&quot;sortBy&quot;:&quot;MOST_PLAYED&quot;,&quot;maxTracks&quot;:25,&quot;includedSongIds&quot;:[&quot;yt:one&quot;]}]</string></map>"#;
        assert!(
            db.import_legacy_smart_playlists_preferences_xml(Some(xml))
                .unwrap()
        );
        let imported = db.load_smart_playlists().unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].id, "liked-mix");
        assert!(imported[0].liked_only);
        assert_eq!(
            imported[0].sort_by,
            audify_core::SmartPlaylistSort::MostPlayed
        );
        assert_eq!(imported[0].max_tracks, 25);
        assert_eq!(imported[0].included_song_ids, vec!["yt:one"]);
        assert!(
            !db.import_legacy_smart_playlists_preferences_xml(Some(xml))
                .unwrap()
        );
    }

    #[test]
    fn settings_and_download_progress_persist() {
        let db = AudifyDatabase::in_memory().unwrap();
        let track = sample_track();
        db.save_track(&track).unwrap();
        db.set_setting("theme", "system").unwrap();
        assert_eq!(db.get_setting("theme").unwrap().as_deref(), Some("system"));
        let record = DownloadRecord {
            track_id: track.id.clone(),
            destination: "music/night-drive.m4a".into(),
            state: "downloading".into(),
            bytes_downloaded: 512,
            total_bytes: Some(1024),
        };
        db.save_download(&record).unwrap();
        assert_eq!(db.load_download(&track.id).unwrap(), Some(record.clone()));
        assert_eq!(db.list_downloads().unwrap(), vec![record.clone()]);
        assert!(db.remove_download(&track.id).unwrap());
        assert!(db.load_download(&track.id).unwrap().is_none());
        assert!(!db.remove_download(&track.id).unwrap());
    }

    #[test]
    fn favorites_history_and_search_recents_persist_and_are_bounded() {
        let db = AudifyDatabase::in_memory().unwrap();
        let track = sample_track();
        db.save_track(&track).unwrap();
        db.set_favorite(&track.id, true, 100).unwrap();
        assert!(db.is_favorite(&track.id).unwrap());
        assert_eq!(db.load_favorites().unwrap(), vec![track.clone()]);
        db.set_favorite(&track.id, false, 200).unwrap();
        assert!(!db.is_favorite(&track.id).unwrap());

        db.record_play(&track.id, 1_000).unwrap();
        db.record_play(&track.id, 2_000).unwrap();
        let history = db.load_history(10).unwrap();
        assert_eq!(history[0].0, track);
        assert_eq!(history[0].1.play_count, 2);
        assert_eq!(history[0].1.last_played_at_ms, 2_000);

        for index in 0..25 {
            db.record_search_query(&format!("query {index}"), index + 1)
                .unwrap();
        }
        assert_eq!(db.load_search_queries().unwrap().len(), 20);
        assert_eq!(db.load_search_queries().unwrap()[0], "query 24");
        db.record_search_query("   ", 99).unwrap();
        db.clear_search_history().unwrap();
        assert!(db.load_search_queries().unwrap().is_empty());
    }

    #[test]
    fn playback_state_round_trips_without_storing_stream_credentials() {
        let db = AudifyDatabase::in_memory().unwrap();
        let state = PersistedPlaybackState {
            track_id: Some(TrackId("youtube:abc".into())),
            position_ms: 45_000,
            repeat_mode: "all".into(),
            shuffle_enabled: true,
            playback_speed: 1.25,
            updated_at_ms: 12_000,
        };
        db.save_playback_state(&state).unwrap();
        assert_eq!(db.load_playback_state().unwrap(), Some(state));
    }

    #[test]
    fn local_content_uri_source_round_trips_and_rejects_provider_stream_urls() {
        let db = AudifyDatabase::in_memory().unwrap();
        let mut track = sample_track();
        track.id = TrackId("local:media:42".into());
        db.save_track(&track).unwrap();
        let source = TrackSource {
            track_id: track.id.clone(),
            uri: "content://media/external/audio/media/42".into(),
            source_type: "content_uri".into(),
        };
        db.save_track_source(&source).unwrap();
        assert_eq!(db.load_track_source(&track.id).unwrap(), Some(source));

        let signed_stream = TrackSource {
            track_id: track.id.clone(),
            uri: "https://provider.example/stream?token=secret".into(),
            source_type: "content_uri".into(),
        };
        assert!(matches!(
            db.save_track_source(&signed_stream),
            Err(StorageError::InvalidValue(_))
        ));
    }

    #[test]
    fn entity_search_history_deduplicates_by_identity_and_caps_at_twenty() {
        let db = AudifyDatabase::in_memory().unwrap();
        for index in 0..25 {
            db.record_search_entity(&SearchHistoryRecord {
                id: format!("album:{index}"),
                title: format!("Album {index}"),
                subtitle: "Artist".into(),
                artwork_url: None,
                entity_type: "ALBUM".into(),
                timestamp_ms: index + 1,
            })
            .unwrap();
        }
        let recents = db.load_search_history().unwrap();
        assert_eq!(recents.len(), 20);
        assert_eq!(recents[0].id, "album:24");
        db.record_search_entity(&SearchHistoryRecord {
            id: "album:24".into(),
            title: "Updated title".into(),
            subtitle: "Artist".into(),
            artwork_url: Some("cover".into()),
            entity_type: "ALBUM".into(),
            timestamp_ms: 99,
        })
        .unwrap();
        assert_eq!(db.load_search_history().unwrap()[0].title, "Updated title");
        assert!(db.remove_search_entity("album:24").unwrap());
    }

    #[test]
    fn existing_room_v2_library_is_imported_without_changing_room_schema_version() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(
            r#"PRAGMA user_version=2;
             CREATE TABLE songs(videoId TEXT PRIMARY KEY,title TEXT,artist TEXT,thumbnailUrl TEXT,durationText TEXT,artistId TEXT,artistsJson TEXT,albumId TEXT,albumName TEXT,isVideo INTEGER,isVideoOrigin INTEGER,setVideoId TEXT);
             CREATE TABLE favorites(videoId TEXT PRIMARY KEY,addedAt INTEGER NOT NULL);
             CREATE TABLE history(videoId TEXT PRIMARY KEY,lastPlayedAt INTEGER NOT NULL,playCount INTEGER NOT NULL);
             CREATE TABLE playlists(playlistId TEXT PRIMARY KEY,title TEXT,createdAt INTEGER,updatedAt INTEGER,localRevision INTEGER);
             CREATE TABLE playlist_songs(playlistId TEXT,videoId TEXT,position INTEGER,PRIMARY KEY(playlistId,videoId));
             INSERT INTO songs VALUES('yt:one','Night Drive','Example Artist','cover.jpg','3:35','artist-1','[{"id":"artist-1"}]','album-1','After Dark',1,0,'set-1');
             INSERT INTO favorites VALUES('yt:one',100);
             INSERT INTO history VALUES('yt:one',200,4);
             INSERT INTO playlists VALUES('legacy-playlist','Road trip',50,60,1);
             INSERT INTO playlist_songs VALUES('legacy-playlist','yt:one',0);"#,
        ).unwrap();
        let db = AudifyDatabase { connection };
        db.migrate().unwrap();
        assert_eq!(
            db.connection
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert!(db.is_favorite(&TrackId("yt:one".into())).unwrap());
        assert_eq!(db.load_history(5).unwrap()[0].1.play_count, 4);
        let imported_track = db.load_library().unwrap().tracks()[0].clone();
        assert_eq!(imported_track.artwork_url.as_deref(), Some("cover.jpg"));
        let metadata = db
            .load_track_metadata(&TrackId("yt:one".into()))
            .unwrap()
            .unwrap();
        assert_eq!(metadata.artist_id.as_deref(), Some("artist-1"));
        assert_eq!(
            metadata.artists_json.as_deref(),
            Some("[{\"id\":\"artist-1\"}]")
        );
        assert_eq!(metadata.album_id.as_deref(), Some("album-1"));
        assert!(metadata.is_video);
        assert!(!metadata.is_video_origin);
        assert_eq!(metadata.set_video_id.as_deref(), Some("set-1"));
        let imported = db.list_playlists().unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].name, "Road trip");
        assert_eq!(imported[0].track_ids, vec![TrackId("yt:one".into())]);
    }

    #[test]
    fn shared_preferences_search_history_imports_entities_and_addon_queries_once() {
        let db = AudifyDatabase::in_memory().unwrap();
        let xml = r#"<map>
            <string name="search_history">[{&quot;id&quot;:&quot;q:lofi&quot;,&quot;title&quot;:&quot;lofi&quot;,&quot;subtitle&quot;:&quot;Search query&quot;,&quot;artworkUrl&quot;:null,&quot;entityType&quot;:&quot;TRACK&quot;,&quot;timestamp&quot;:900},{&quot;id&quot;:&quot;MPSPPshow&quot;,&quot;title&quot;:&quot;Podcast&quot;,&quot;subtitle&quot;:&quot;Show&quot;,&quot;artworkUrl&quot;:null,&quot;entityType&quot;:&quot;TRACK&quot;,&quot;timestamp&quot;:800}]</string>
            <string name="addon_search_history">[&quot;ambient&quot;,&quot;instrumental&quot;,&quot;ambient&quot;]</string>
        </map>"#;
        assert!(db.import_legacy_search_preferences_xml(Some(xml)).unwrap());
        let entities = db.load_search_history().unwrap();
        assert_eq!(entities.len(), 2);
        assert_eq!(entities[0].id, "q:lofi");
        assert_eq!(entities[1].entity_type, "OTHER");
        assert_eq!(
            db.load_search_queries().unwrap(),
            vec!["ambient", "instrumental"]
        );
        assert!(!db.import_legacy_search_preferences_xml(Some(xml)).unwrap());
        assert_eq!(db.load_search_history().unwrap().len(), 2);
    }

    #[test]
    fn missing_shared_preferences_file_does_not_mark_search_import_complete() {
        let db = AudifyDatabase::in_memory().unwrap();
        assert!(!db.import_legacy_search_preferences_xml(None).unwrap());
        assert!(
            db.import_legacy_search_preferences_xml(Some("<map></map>"))
                .unwrap()
        );
    }

    #[test]
    fn primitive_settings_import_preserves_values_and_skips_auth_material() {
        let db = AudifyDatabase::in_memory().unwrap();
        let xml = r#"<map>
            <string name="theme_mode">dark</string>
            <boolean name="reduce_dynamic_blur" value="false" />
            <int name="library_sort_order" value="3" />
            <string name="search_history">[]</string>
            <string name="access_token">must-not-be-copied</string>
            <string name="provider_cookie">must-not-be-copied</string>
        </map>"#;
        assert!(
            db.import_legacy_settings_preferences_xml(Some(xml))
                .unwrap()
        );
        assert_eq!(
            db.get_setting("theme_mode").unwrap().as_deref(),
            Some("dark")
        );
        assert_eq!(
            db.get_setting("reduce_dynamic_blur").unwrap().as_deref(),
            Some("false")
        );
        assert_eq!(
            db.get_setting("library_sort_order").unwrap().as_deref(),
            Some("3")
        );
        assert_eq!(db.get_setting("access_token").unwrap(), None);
        assert_eq!(db.get_setting("provider_cookie").unwrap(), None);
        assert!(
            !db.import_legacy_settings_preferences_xml(Some(xml))
                .unwrap()
        );
    }

    #[test]
    fn legacy_skip_ranges_migrate_from_original_appsettings_json_fixture_once() {
        let db = AudifyDatabase::in_memory().unwrap();
        let fixture = include_str!("../tests/fixtures/legacy_skip_segments_by_track.json");
        db.set_setting("skip_segments_by_track", fixture).unwrap();
        assert!(db.migrate_legacy_skip_segments_setting().unwrap());
        let migrated: serde_json::Value = serde_json::from_str(
            db.get_setting("rust_skip_segments_v1")
                .unwrap()
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            migrated["yt:fixture-track"],
            serde_json::json!([[12_345, 23_456], [40_000, 50_000]])
        );
        assert_eq!(
            migrated["local:second-track"],
            serde_json::json!([[1_000, 2_500]])
        );
        assert_eq!(
            db.get_setting("skip_segments_by_track").unwrap().as_deref(),
            Some(fixture)
        );
        assert!(!db.migrate_legacy_skip_segments_setting().unwrap());
    }

    #[test]
    fn legacy_skip_range_migration_preserves_existing_rust_entries_and_merges_missing_tracks() {
        let db = AudifyDatabase::in_memory().unwrap();
        db.set_setting(
            "skip_segments_by_track",
            r#"{"track:existing":[[100,200]],"track:legacy":[[300,500]]}"#,
        )
        .unwrap();
        db.set_setting(
            "rust_skip_segments_v1",
            r#"{"track:existing":[[10,20]],"track:rust-only":[[700,900]]}"#,
        )
        .unwrap();
        assert!(db.migrate_legacy_skip_segments_setting().unwrap());
        let migrated: serde_json::Value = serde_json::from_str(
            db.get_setting("rust_skip_segments_v1")
                .unwrap()
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(migrated["track:existing"], serde_json::json!([[10, 20]]));
        assert_eq!(migrated["track:legacy"], serde_json::json!([[300, 500]]));
        assert_eq!(migrated["track:rust-only"], serde_json::json!([[700, 900]]));
    }

    #[test]
    fn empty_legacy_skip_ranges_complete_migration_without_creating_a_rust_setting() {
        let db = AudifyDatabase::in_memory().unwrap();
        db.set_setting("skip_segments_by_track", "{}").unwrap();
        assert!(db.migrate_legacy_skip_segments_setting().unwrap());
        assert_eq!(db.get_setting("rust_skip_segments_v1").unwrap(), None);
        assert!(!db.migrate_legacy_skip_segments_setting().unwrap());
    }

    #[test]
    fn malformed_legacy_skip_ranges_roll_back_without_marking_migration_complete() {
        let db = AudifyDatabase::in_memory().unwrap();
        db.set_setting("skip_segments_by_track", "{not-json")
            .unwrap();
        assert!(db.migrate_legacy_skip_segments_setting().is_err());
        assert_eq!(db.get_setting("rust_skip_segments_v1").unwrap(), None);
        assert!(db.migrate_legacy_skip_segments_setting().is_err());
    }

    #[test]
    fn malformed_rust_skip_setting_rolls_back_legacy_merge_and_keeps_both_values() {
        let db = AudifyDatabase::in_memory().unwrap();
        db.set_setting("skip_segments_by_track", r#"{"track:one":[[100,200]]}"#)
            .unwrap();
        db.set_setting("rust_skip_segments_v1", "broken-rust-json")
            .unwrap();
        assert!(db.migrate_legacy_skip_segments_setting().is_err());
        assert_eq!(
            db.get_setting("skip_segments_by_track").unwrap().as_deref(),
            Some(r#"{"track:one":[[100,200]]}"#)
        );
        assert_eq!(
            db.get_setting("rust_skip_segments_v1").unwrap().as_deref(),
            Some("broken-rust-json")
        );
        assert!(db.migrate_legacy_skip_segments_setting().is_err());
    }

    #[test]
    fn android_app_data_opens_room_database_path_and_imports_shared_preferences_file() {
        let root = std::env::temp_dir().join(format!(
            "audify-storage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let files = root.join("files");
        let shared_prefs = root.join("shared_prefs");
        std::fs::create_dir_all(&files).unwrap();
        std::fs::create_dir_all(&shared_prefs).unwrap();
        std::fs::write(
            shared_prefs.join("audify_settings.xml"),
            "<map><string name=\"theme_mode\">dark</string><string name=\"search_history\">[]</string></map>",
        ).unwrap();

        let db = AudifyDatabase::open_android_app_data(&files).unwrap();
        assert!(root.join("databases").join("audify-library.db").exists());
        assert_eq!(
            db.import_android_shared_preferences(&files).unwrap(),
            (true, true)
        );
        assert_eq!(
            db.get_setting("theme_mode").unwrap().as_deref(),
            Some("dark")
        );
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn existing_rust_v1_database_adds_artwork_column_and_preserves_library_and_playlists() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(
            "PRAGMA user_version=1;
             CREATE TABLE tracks(track_id TEXT PRIMARY KEY NOT NULL,title TEXT NOT NULL,artist TEXT NOT NULL,album TEXT,duration_ms INTEGER);
             CREATE TABLE playlists(id INTEGER PRIMARY KEY,name TEXT NOT NULL,created_at INTEGER NOT NULL DEFAULT (unixepoch()));
             CREATE TABLE playlist_tracks(playlist_id INTEGER NOT NULL,track_id TEXT NOT NULL,position INTEGER NOT NULL,PRIMARY KEY(playlist_id,position));
             CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE downloads(track_id TEXT PRIMARY KEY,destination TEXT NOT NULL,state TEXT NOT NULL,bytes_downloaded INTEGER NOT NULL DEFAULT 0,total_bytes INTEGER);
             INSERT INTO tracks VALUES('local:old','Old Track','Artist','Old Album',180000);
             INSERT INTO playlists VALUES(7,'Old Playlist',100);
             INSERT INTO playlist_tracks VALUES(7,'local:old',0);
             INSERT INTO settings VALUES('theme_mode','dark');",
        ).unwrap();
        let db = AudifyDatabase { connection };
        db.migrate().unwrap();
        assert_eq!(
            db.connection
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            1
        );
        let tracks = db.load_library().unwrap();
        assert_eq!(tracks.tracks().len(), 1);
        assert_eq!(tracks.tracks()[0].title, "Old Track");
        assert_eq!(tracks.tracks()[0].artwork_url, None);
        let playlist = db.load_playlist(7).unwrap().unwrap();
        assert_eq!(playlist.name, "Old Playlist");
        assert_eq!(playlist.track_ids, vec![TrackId("local:old".into())]);
        assert_eq!(
            db.get_setting("theme_mode").unwrap().as_deref(),
            Some("dark")
        );
    }

    #[test]
    fn existing_rust_track_metadata_table_receives_added_timestamp_column() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE tracks(track_id TEXT PRIMARY KEY NOT NULL,title TEXT NOT NULL,artist TEXT NOT NULL,album TEXT,duration_ms INTEGER,artwork_url TEXT);
                 CREATE TABLE rust_track_metadata(track_id TEXT PRIMARY KEY NOT NULL,artist_id TEXT,artists_json TEXT,album_id TEXT,is_video INTEGER NOT NULL DEFAULT 0,is_video_origin INTEGER NOT NULL DEFAULT 0,set_video_id TEXT);
                 INSERT INTO tracks VALUES('local:one','One','Artist',NULL,180000,NULL);
                 INSERT INTO rust_track_metadata(track_id,artist_id) VALUES('local:one','artist:one');",
            )
            .unwrap();
        let db = AudifyDatabase { connection };
        db.migrate().unwrap();
        let metadata = db
            .load_track_metadata(&TrackId("local:one".into()))
            .unwrap()
            .unwrap();
        assert_eq!(metadata.artist_id.as_deref(), Some("artist:one"));
        assert_eq!(metadata.local_date_added_seconds, None);
    }
}
