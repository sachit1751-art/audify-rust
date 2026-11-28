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
             PRAGMA user_version = 1;",
        )?;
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
            .execute("INSERT INTO playlists(name) VALUES(?1)", [name])?;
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
            "SELECT COALESCE(MAX(position)+1,0) FROM playlist_tracks WHERE playlist_id=?1",
            [playlist_id],
            |row| row.get(0),
        )?;
        self.connection.execute(
            "INSERT INTO playlist_tracks(playlist_id,track_id,position) VALUES(?1,?2,?3)",
            params![playlist_id, track_id.0, position],
        )?;
        Ok(())
    }

    pub fn remove_from_playlist(
        &self,
        playlist_id: i64,
        track_id: &TrackId,
    ) -> StorageResult<bool> {
        let removed = self.connection.execute(
            "DELETE FROM playlist_tracks WHERE rowid=(SELECT rowid FROM playlist_tracks WHERE playlist_id=?1 AND track_id=?2 ORDER BY position LIMIT 1)",
            params![playlist_id, track_id.0],
        )?;
        Ok(removed > 0)
    }

    pub fn delete_playlist(&self, playlist_id: i64) -> StorageResult<bool> {
        let removed = self
            .connection
            .execute("DELETE FROM playlists WHERE id=?1", [playlist_id])?;
        Ok(removed > 0)
    }

    pub fn load_playlist(&self, playlist_id: i64) -> StorageResult<Option<Playlist>> {
        let name: Option<String> = self
            .connection
            .query_row(
                "SELECT name FROM playlists WHERE id=?1",
                [playlist_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(name) = name else {
            return Ok(None);
        };
        let mut statement = self.connection.prepare(
            "SELECT track_id FROM playlist_tracks WHERE playlist_id=?1 ORDER BY position",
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
}
