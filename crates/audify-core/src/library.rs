use crate::{Track, TrackId};

/// A provider-neutral media catalogue. Provider adapters populate it; UI code never calls providers directly.
#[derive(Clone, Debug, Default)]
pub struct MusicLibrary {
    tracks: Vec<Track>,
}

impl MusicLibrary {
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// Inserts or replaces by stable provider-qualified ID; returns true when a new item was added.
    pub fn upsert(&mut self, track: Track) -> bool {
        if let Some(existing) = self.tracks.iter_mut().find(|item| item.id == track.id) {
            *existing = track;
            false
        } else {
            self.tracks.push(track);
            true
        }
    }

    pub fn remove(&mut self, id: &TrackId) -> Option<Track> {
        let index = self.tracks.iter().position(|track| &track.id == id)?;
        Some(self.tracks.remove(index))
    }

    pub fn search(&self, query: &str) -> Vec<&Track> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return self.tracks.iter().collect();
        }
        self.tracks
            .iter()
            .filter(|track| {
                track.title.to_lowercase().contains(&query)
                    || track.artist.to_lowercase().contains(&query)
                    || track
                        .album
                        .as_ref()
                        .is_some_and(|album| album.to_lowercase().contains(&query))
            })
            .collect()
    }
}

/// A resolved stream is short-lived; credentials and signed URLs should not be persisted in the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamVariant {
    pub url: String,
    pub mime_type: Option<String>,
    pub bitrate: Option<u32>,
    pub expires_at_epoch_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    Unavailable,
    AuthenticationRequired,
    InvalidCredentials,
    RateLimited { retry_after_ms: Option<u64> },
    Cancelled,
    Unsupported,
    Network(String),
    InvalidResponse(String),
    HttpStatus(u16),
}

/// Provider implementations are responsible for service-specific authentication and request policy.
#[async_trait::async_trait]
pub trait MusicProvider: Send + Sync {
    fn provider_id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn is_configured(&self) -> bool;
    async fn search(&self, query: &str) -> Result<Vec<Track>, ProviderError>;
    async fn resolve_stream(&self, track: &Track) -> Result<Vec<StreamVariant>, ProviderError>;
    async fn resolve_artwork(&self, track: &Track) -> Result<Option<String>, ProviderError> {
        Ok(track.artwork_url.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str, artist: &str, album: Option<&str>) -> Track {
        Track {
            id: TrackId(id.into()),
            title: title.into(),
            artist: artist.into(),
            album: album.map(str::to_owned),
            duration_ms: None,
            artwork_url: None,
        }
    }

    #[test]
    fn upsert_updates_existing_track_without_creating_duplicate() {
        let mut library = MusicLibrary::default();
        assert!(library.upsert(track("local:1", "Old title", "Artist", None)));
        assert!(!library.upsert(track("local:1", "New title", "Artist", None)));
        assert_eq!(library.tracks().len(), 1);
        assert_eq!(library.tracks()[0].title, "New title");
    }

    #[test]
    fn search_matches_title_artist_and_album_case_insensitively() {
        let mut library = MusicLibrary::default();
        library.upsert(track("a", "Night Drive", "The Example", Some("After Dark")));
        library.upsert(track("b", "Morning", "Another Artist", None));
        assert_eq!(library.search("NIGHT").len(), 1);
        assert_eq!(library.search("example").len(), 1);
        assert_eq!(library.search("after dark").len(), 1);
        assert_eq!(library.search("").len(), 2);
    }

    #[test]
    fn remove_uses_provider_qualified_track_identity() {
        let mut library = MusicLibrary::default();
        library.upsert(track("youtube:1", "Same", "Artist", None));
        library.upsert(track("local:1", "Same", "Artist", None));
        assert!(library.remove(&TrackId("youtube:1".into())).is_some());
        assert_eq!(library.tracks().len(), 1);
        assert_eq!(library.tracks()[0].id, TrackId("local:1".into()));
    }
}
