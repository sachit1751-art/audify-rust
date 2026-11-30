mod navigation;
pub use navigation::{AppDestination, AppNavigator, AppRoute, AppTab, BackAction, RouteEntry};
mod library;
mod lyrics;
pub use library::{
    MusicLibrary, MusicProvider, ProviderError, StreamVariant, rank_stream_variants,
};
pub use lyrics::{LyricLine, LyricWord, LyricsTimeline};
mod queue;
pub use queue::PlaybackQueue;
mod skip_segments;
mod smart_playlist;
pub use skip_segments::{
    MAX_SKIP_SEGMENTS_PER_TRACK, SkipSegment, active_skip_segment, format_skip_timestamp,
    normalize_skip_segments, parse_skip_timestamp,
};
pub use smart_playlist::{
    SmartPlaylistCandidate, SmartPlaylistDefinition, SmartPlaylistEngine, SmartPlaylistListening,
    SmartPlaylistSort,
};

/// Stable media identity. Provider-specific identifiers remain namespaced.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrackId(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub id: TrackId,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_ms: Option<u64>,
    pub artwork_url: Option<String>,
}

/// Queue identity is distinct from track identity: the same track may occur more than once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueEntry {
    pub occurrence_id: u64,
    pub track: Track,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackStatus {
    #[default]
    Idle,
    Paused,
    Playing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaybackSnapshot {
    pub status: PlaybackStatus,
    pub current_occurrence: Option<u64>,
    pub position_ms: u64,
}

/// Platform-independent playback state machine. Audio output is supplied by platform adapters.
#[derive(Clone, Debug, Default)]
pub struct PlaybackController {
    snapshot: PlaybackSnapshot,
}

impl PlaybackController {
    pub fn snapshot(&self) -> &PlaybackSnapshot {
        &self.snapshot
    }

    pub fn load(&mut self, occurrence_id: u64) {
        self.snapshot = PlaybackSnapshot {
            status: PlaybackStatus::Paused,
            current_occurrence: Some(occurrence_id),
            position_ms: 0,
        };
    }

    pub fn play(&mut self) -> bool {
        if self.snapshot.current_occurrence.is_none() {
            return false;
        }
        self.snapshot.status = PlaybackStatus::Playing;
        true
    }

    pub fn pause(&mut self) {
        if self.snapshot.current_occurrence.is_some() {
            self.snapshot.status = PlaybackStatus::Paused;
        }
    }

    pub fn seek_to(&mut self, position_ms: u64) {
        self.snapshot.position_ms = position_ms;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_requires_a_loaded_queue_occurrence() {
        let mut playback = PlaybackController::default();
        assert!(!playback.play());
        assert_eq!(playback.snapshot().status, PlaybackStatus::Idle);
    }

    #[test]
    fn load_play_pause_preserves_occurrence_and_position() {
        let mut playback = PlaybackController::default();
        playback.load(42);
        assert!(playback.play());
        playback.seek_to(12_500);
        playback.pause();

        assert_eq!(playback.snapshot().status, PlaybackStatus::Paused);
        assert_eq!(playback.snapshot().current_occurrence, Some(42));
        assert_eq!(playback.snapshot().position_ms, 12_500);
    }

    #[test]
    fn duplicate_tracks_can_have_distinct_queue_occurrences() {
        let track = Track {
            id: TrackId("youtube:abc123".into()),
            title: "Example".into(),
            artist: "Artist".into(),
            album: None,
            duration_ms: Some(180_000),
            artwork_url: None,
        };
        let first = QueueEntry {
            occurrence_id: 1,
            track: track.clone(),
        };
        let second = QueueEntry {
            occurrence_id: 2,
            track,
        };
        assert_eq!(first.track.id, second.track.id);
        assert_ne!(first.occurrence_id, second.occurrence_id);
    }
}
