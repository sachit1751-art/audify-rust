use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use audify_audio::{AudioEngine, AudioError, EngineState};
use audify_core::{PlaybackQueue, Track};

/// Connects the provider-neutral queue to the native Rust audio engine for local files.
pub struct PlaybackSession {
    queue: PlaybackQueue,
    local_sources: HashMap<u64, PathBuf>,
    engine: Option<AudioEngine>,
}

impl Default for PlaybackSession {
    fn default() -> Self {
        Self {
            queue: PlaybackQueue::default(),
            local_sources: HashMap::new(),
            engine: None,
        }
    }
}

impl PlaybackSession {
    pub fn queue(&self) -> &PlaybackQueue {
        &self.queue
    }

    pub fn enqueue_local(&mut self, track: Track, path: impl AsRef<Path>) -> u64 {
        let occurrence = self.queue.append(track);
        self.local_sources
            .insert(occurrence, path.as_ref().to_path_buf());
        occurrence
    }

    pub fn insert_next_local(&mut self, track: Track, path: impl AsRef<Path>) -> u64 {
        let occurrence = self.queue.insert_next(track);
        self.local_sources
            .insert(occurrence, path.as_ref().to_path_buf());
        occurrence
    }

    pub fn play_occurrence(&mut self, occurrence_id: u64) -> Result<(), AudioError> {
        if !self
            .queue
            .entries()
            .iter()
            .any(|entry| entry.occurrence_id == occurrence_id)
        {
            return Err(AudioError::UnsupportedInput(
                "queue occurrence no longer exists".into(),
            ));
        }
        let path = self.local_sources.get(&occurrence_id).ok_or_else(|| {
            AudioError::UnsupportedInput("queue item has no local-file source".into())
        })?;
        let engine = AudioEngine::open(path)?;
        self.stop();
        if !self.queue.select(occurrence_id) {
            return Err(AudioError::UnsupportedInput(
                "queue occurrence no longer exists".into(),
            ));
        }
        self.engine = Some(engine);
        Ok(())
    }

    pub fn play_next(&mut self) -> Result<Option<u64>, AudioError> {
        let Some(next) = self.queue.next_entry().map(|entry| entry.occurrence_id) else {
            self.stop();
            return Ok(None);
        };
        self.play_occurrence(next)?;
        Ok(Some(next))
    }

    pub fn pause(&self) {
        if let Some(engine) = &self.engine {
            engine.pause();
        }
    }

    pub fn resume(&self) {
        if let Some(engine) = &self.engine {
            engine.resume();
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut engine) = self.engine.take() {
            engine.stop();
        }
    }

    pub fn state(&self) -> EngineState {
        self.engine
            .as_ref()
            .map_or(EngineState::Stopped, AudioEngine::state)
    }

    pub fn elapsed(&self) -> Duration {
        self.engine
            .as_ref()
            .map_or(Duration::ZERO, AudioEngine::elapsed)
    }

    pub fn remove(&mut self, occurrence_id: u64) -> bool {
        let was_current = self
            .queue
            .current()
            .is_some_and(|entry| entry.occurrence_id == occurrence_id);
        let removed = self.queue.remove(occurrence_id).is_some();
        if removed {
            self.local_sources.remove(&occurrence_id);
            if was_current {
                self.stop();
            }
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audify_core::TrackId;

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: TrackId(id.into()),
            title: title.into(),
            artist: "Test".into(),
            album: None,
            duration_ms: None,
        }
    }

    #[test]
    fn local_queue_entries_keep_independent_paths_and_occurrence_ids() {
        let mut session = PlaybackSession::default();
        let first = session.enqueue_local(track("local:same", "Same"), "music/one.flac");
        let second = session.enqueue_local(track("local:same", "Same"), "music/two.flac");
        assert_ne!(first, second);
        assert_eq!(session.queue().entries().len(), 2);
        assert_eq!(
            session.queue().entries()[0].track.id,
            session.queue().entries()[1].track.id
        );
    }

    #[test]
    fn insert_next_keeps_queue_selection_semantics() {
        let mut session = PlaybackSession::default();
        let first = session.enqueue_local(track("local:a", "A"), "a.wav");
        let last = session.enqueue_local(track("local:c", "C"), "c.wav");
        assert!(session.queue.select(first));
        let middle = session.insert_next_local(track("local:b", "B"), "b.wav");
        assert_eq!(
            session
                .queue()
                .entries()
                .iter()
                .map(|entry| entry.occurrence_id)
                .collect::<Vec<_>>(),
            vec![first, middle, last]
        );
    }

    #[test]
    fn removing_a_queue_occurrence_removes_its_source_mapping() {
        let mut session = PlaybackSession::default();
        let occurrence = session.enqueue_local(track("local:a", "A"), "a.wav");
        assert!(session.remove(occurrence));
        assert!(session.queue().entries().is_empty());
        assert!(!session.remove(occurrence));
    }
}
