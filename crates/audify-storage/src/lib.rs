use audify_core::{MusicLibrary, Track, TrackId};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

#[derive(Debug)]
pub enum StorageError {
    Sqlite(rusqlite::Error),
    InvalidValue(&'static str),
}

impl From<rusqlite::Error> for StorageError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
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

    fn migrate(&self) -> StorageResult<()> {
        self.connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS tracks (
                 track_id TEXT PRIMARY KEY NOT NULL,
                 title TEXT NOT NULL,
                 artist TEXT NOT NULL,
                 album TEXT,
                 duration_ms INTEGER CHECK(duration_ms IS NULL OR duration_ms >= 0)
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
                "INSERT OR IGNORE INTO tracks(track_id,title,artist,album,duration_ms)
                 SELECT videoId,COALESCE(title,''),COALESCE(artist,''),albumName,
                   CASE WHEN durationText GLOB '[0-9]*:[0-9]*' THEN
                     CAST(substr(durationText,1,instr(durationText,':')-1) AS INTEGER)*60000 +
                     CAST(substr(durationText,instr(durationText,':')+1) AS INTEGER)*1000
                   ELSE NULL END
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
            "INSERT INTO tracks(track_id,title,artist,album,duration_ms) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(track_id) DO UPDATE SET title=excluded.title, artist=excluded.artist, album=excluded.album, duration_ms=excluded.duration_ms",
            params![track.id.0, track.title, track.artist, track.album, duration],
        )?;
        Ok(())
    }

    pub fn load_library(&self) -> StorageResult<MusicLibrary> {
        let mut statement = self.connection.prepare("SELECT track_id,title,artist,album,duration_ms FROM tracks ORDER BY title COLLATE NOCASE")?;
        let rows = statement.query_map([], |row| {
            let duration: Option<i64> = row.get(4)?;
            Ok(Track {
                id: TrackId(row.get(0)?),
                title: row.get(1)?,
                artist: row.get(2)?,
                album: row.get(3)?,
                duration_ms: duration.map(|value| value as u64),
            })
        })?;
        let mut library = MusicLibrary::default();
        for row in rows {
            library.upsert(row?);
        }
        Ok(library)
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
            "SELECT t.track_id,t.title,t.artist,t.album,t.duration_ms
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
            "SELECT t.track_id,t.title,t.artist,t.album,t.duration_ms,h.last_played_at_ms,h.play_count
             FROM rust_history h JOIN tracks t ON t.track_id=h.track_id
             ORDER BY h.last_played_at_ms DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit], |row| {
            let track = track_from_row(row)?;
            let history = HistoryRecord {
                track_id: track.id.clone(),
                last_played_at_ms: row.get::<_, i64>(5)?.max(0) as u64,
                play_count: row.get::<_, i64>(6)?.max(1) as u32,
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
}

fn to_sqlite_int(value: u64, label: &'static str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::InvalidValue(label))
}

fn track_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
    let duration: Option<i64> = row.get(4)?;
    Ok(Track {
        id: TrackId(row.get(0)?),
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        duration_ms: duration.map(|value| value.max(0) as u64),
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
        assert_eq!(db.load_download(&track.id).unwrap(), Some(record));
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
            "PRAGMA user_version=2;
             CREATE TABLE songs(videoId TEXT PRIMARY KEY,title TEXT,artist TEXT,thumbnailUrl TEXT,durationText TEXT,artistId TEXT,artistsJson TEXT,albumId TEXT,albumName TEXT,isVideo INTEGER,isVideoOrigin INTEGER,setVideoId TEXT);
             CREATE TABLE favorites(videoId TEXT PRIMARY KEY,addedAt INTEGER NOT NULL);
             CREATE TABLE history(videoId TEXT PRIMARY KEY,lastPlayedAt INTEGER NOT NULL,playCount INTEGER NOT NULL);
             CREATE TABLE playlists(playlistId TEXT PRIMARY KEY,title TEXT,createdAt INTEGER,updatedAt INTEGER,localRevision INTEGER);
             CREATE TABLE playlist_songs(playlistId TEXT,videoId TEXT,position INTEGER,PRIMARY KEY(playlistId,videoId));
             INSERT INTO songs VALUES('yt:one','Night Drive','Example Artist',NULL,'3:35',NULL,NULL,NULL,'After Dark',0,0,NULL);
             INSERT INTO favorites VALUES('yt:one',100);
             INSERT INTO history VALUES('yt:one',200,4);
             INSERT INTO playlists VALUES('legacy-playlist','Road trip',50,60,1);
             INSERT INTO playlist_songs VALUES('legacy-playlist','yt:one',0);",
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
        let imported = db.list_playlists().unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].name, "Road trip");
        assert_eq!(imported[0].track_ids, vec![TrackId("yt:one".into())]);
    }
}
