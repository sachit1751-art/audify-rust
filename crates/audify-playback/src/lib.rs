use std::{
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
    time::Duration,
};

pub use audify_audio::{AudioEngine, AudioError, EngineState, PreparedAudio};
use audify_core::{PlaybackQueue, Track};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepeatMode {
    #[default]
    Off,
    One,
    All,
}

/// Connects the provider-neutral queue to the native Rust audio engine for local files.
pub struct PlaybackSession {
    queue: PlaybackQueue,
    local_sources: HashMap<u64, PathBuf>,
    remote_sources: HashMap<u64, (String, String)>,
    engine: Option<AudioEngine>,
    repeat_mode: RepeatMode,
    shuffle_enabled: bool,
    unshuffled_order: Option<Vec<u64>>,
}

impl Default for PlaybackSession {
    fn default() -> Self {
        Self {
            queue: PlaybackQueue::default(),
            local_sources: HashMap::new(),
            remote_sources: HashMap::new(),
            engine: None,
            repeat_mode: RepeatMode::Off,
            shuffle_enabled: false,
            unshuffled_order: None,
        }
    }
}

impl PlaybackSession {
    pub fn queue(&self) -> &PlaybackQueue {
        &self.queue
    }

    pub fn repeat_mode(&self) -> RepeatMode {
        self.repeat_mode
    }

    pub fn set_volume(&self, volume: f32) {
        if let Some(engine) = &self.engine {
            engine.set_volume(volume);
        }
    }

    pub fn volume(&self) -> f32 {
        self.engine.as_ref().map_or(1.0, AudioEngine::volume)
    }

    pub fn set_repeat_mode(&mut self, mode: RepeatMode) {
        self.repeat_mode = mode;
    }

    pub fn shuffle_enabled(&self) -> bool {
        self.shuffle_enabled
    }

    /// Shuffle only the unplayed queue tail; disabling shuffle restores the saved order.
    pub fn set_shuffle(&mut self, enabled: bool, seed: u64) {
        if enabled == self.shuffle_enabled {
            return;
        }
        if enabled {
            self.unshuffled_order = Some(
                self.queue
                    .entries()
                    .iter()
                    .map(|entry| entry.occurrence_id)
                    .collect(),
            );
            self.queue.shuffle_remaining(seed);
        } else if let Some(order) = self.unshuffled_order.take() {
            let _ = self.queue.reorder(&order);
        }
        self.shuffle_enabled = enabled;
    }

    pub fn enqueue_local(&mut self, track: Track, path: impl AsRef<Path>) -> u64 {
        let occurrence = self.queue.append(track);
        self.local_sources
            .insert(occurrence, path.as_ref().to_path_buf());
        if let Some(order) = &mut self.unshuffled_order {
            order.push(occurrence);
        }
        occurrence
    }

    pub fn insert_next_local(&mut self, track: Track, path: impl AsRef<Path>) -> u64 {
        let occurrence = self.queue.insert_next(track);
        self.local_sources
            .insert(occurrence, path.as_ref().to_path_buf());
        if let Some(order) = &mut self.unshuffled_order {
            let current = self.queue.current().map(|entry| entry.occurrence_id);
            let index = current
                .and_then(|id| order.iter().position(|entry| *entry == id))
                .map_or(0, |index| index + 1);
            order.insert(index.min(order.len()), occurrence);
        }
        occurrence
    }

    /// Adds a provider-resolved HTTPS stream to the queue without persisting
    /// its short-lived signed URL. The URL exists only in this live session.
    pub fn enqueue_remote(
        &mut self,
        track: Track,
        url: impl Into<String>,
        mime_type: impl Into<String>,
    ) -> u64 {
        let occurrence = self.queue.append(track);
        self.remote_sources
            .insert(occurrence, (url.into(), mime_type.into()));
        if let Some(order) = &mut self.unshuffled_order {
            order.push(occurrence);
        }
        occurrence
    }

    pub fn insert_next_remote(
        &mut self,
        track: Track,
        url: impl Into<String>,
        mime_type: impl Into<String>,
    ) -> u64 {
        let occurrence = self.queue.insert_next(track);
        self.remote_sources
            .insert(occurrence, (url.into(), mime_type.into()));
        if let Some(order) = &mut self.unshuffled_order {
            let current = self.queue.current().map(|entry| entry.occurrence_id);
            let index = current
                .and_then(|id| order.iter().position(|entry| *entry == id))
                .map_or(0, |index| index + 1);
            order.insert(index.min(order.len()), occurrence);
        }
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
        let engine = if let Some(path) = self.local_sources.get(&occurrence_id) {
            AudioEngine::open(path)?
        } else if let Some((url, mime_type)) = self.remote_sources.get(&occurrence_id) {
            AudioEngine::open_url(url, format!("stream.{}", source_extension(mime_type)))?
        } else {
            return Err(AudioError::UnsupportedInput(
                "queue item has no local or remote audio source".into(),
            ));
        };
        self.stop();
        if !self.queue.select(occurrence_id) {
            return Err(AudioError::UnsupportedInput(
                "queue occurrence no longer exists".into(),
            ));
        }
        self.engine = Some(engine);
        Ok(())
    }

    /// Starts a queued occurrence from an already-open descriptor (Android SAF/MediaStore).
    pub fn play_occurrence_with_file(
        &mut self,
        occurrence_id: u64,
        file: File,
    ) -> Result<(), AudioError> {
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
        let engine = AudioEngine::open_file(file, "content-uri")?;
        self.stop();
        if !self.queue.select(occurrence_id) {
            return Err(AudioError::UnsupportedInput(
                "queue occurrence no longer exists".into(),
            ));
        }
        self.engine = Some(engine);
        Ok(())
    }

    /// Installs an engine prepared on a background worker for a provider URL.
    /// The URL remains only in this in-memory queue source map.
    pub fn play_remote_engine(
        &mut self,
        track: Track,
        url: impl Into<String>,
        mime_type: impl Into<String>,
        engine: AudioEngine,
    ) -> u64 {
        let occurrence = self.enqueue_remote(track, url, mime_type);
        self.stop();
        let _ = self.queue.select(occurrence);
        self.engine = Some(engine);
        occurrence
    }

    pub fn play_next(&mut self) -> Result<Option<u64>, AudioError> {
        let next = self
            .queue
            .next_entry()
            .map(|entry| entry.occurrence_id)
            .or_else(|| {
                (self.repeat_mode == RepeatMode::All)
                    .then(|| {
                        self.queue
                            .entries()
                            .first()
                            .map(|entry| entry.occurrence_id)
                    })
                    .flatten()
            });
        let Some(next) = next else {
            self.stop();
            return Ok(None);
        };
        self.play_occurrence(next)?;
        Ok(Some(next))
    }

    /// Restarts the current item after three seconds; otherwise moves to the previous queue item.
    pub fn play_previous(&mut self) -> Result<Option<u64>, AudioError> {
        if self
            .engine
            .as_ref()
            .is_some_and(|engine| engine.elapsed() > Duration::from_secs(3))
        {
            let current = self.queue.current().map(|entry| entry.occurrence_id);
            if let Some(current) = current {
                self.play_occurrence(current)?;
                return Ok(Some(current));
            }
        }
        let Some(previous) = self.queue.previous_entry().map(|entry| entry.occurrence_id) else {
            if let Some(current) = self.queue.current().map(|entry| entry.occurrence_id) {
                self.play_occurrence(current)?;
                return Ok(Some(current));
            }
            return Ok(None);
        };
        self.play_occurrence(previous)?;
        Ok(Some(previous))
    }

    /// Called by the app's playback event loop when the output queue drains.
    pub fn handle_track_ended(&mut self) -> Result<Option<u64>, AudioError> {
        if self.state() != EngineState::Ended {
            return Ok(None);
        }
        // Try the preferred next occurrence, but do not strand playback if
        // its source has disappeared or an expiring provider URL is stale.
        // Continue through the remaining queue in order and stop cleanly if
        // none of the queued sources can be opened.
        for occurrence in self.ended_queue_candidates() {
            if self.play_occurrence(occurrence).is_ok() {
                return Ok(Some(occurrence));
            }
        }
        self.stop();
        Ok(None)
    }

    fn ended_queue_candidates(&self) -> Vec<u64> {
        let entries = self.queue.entries();
        let Some(current_index) = self.queue.current().and_then(|current| {
            entries
                .iter()
                .position(|entry| entry.occurrence_id == current.occurrence_id)
        }) else {
            return entries
                .first()
                .map(|entry| vec![entry.occurrence_id])
                .unwrap_or_default();
        };

        let mut candidates = Vec::with_capacity(entries.len());
        if self.repeat_mode == RepeatMode::One {
            candidates.push(entries[current_index].occurrence_id);
        }
        candidates.extend(
            entries[current_index + 1..]
                .iter()
                .map(|entry| entry.occurrence_id),
        );
        if self.repeat_mode == RepeatMode::All {
            candidates.extend(
                entries[..=current_index]
                    .iter()
                    .map(|entry| entry.occurrence_id),
            );
        }
        candidates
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

    pub fn is_playing(&self) -> bool {
        self.state() == EngineState::Playing
    }

    pub fn is_paused(&self) -> bool {
        self.state() == EngineState::Paused
    }

    pub fn elapsed(&self) -> Duration {
        self.engine
            .as_ref()
            .map_or(Duration::ZERO, AudioEngine::elapsed)
    }

    pub fn seek_to_ms(&self, position_ms: u64) -> Result<(), AudioError> {
        let position_ms = self
            .current_track()
            .and_then(|track| track.duration_ms)
            .map_or(position_ms, |duration| position_ms.min(duration));
        self.engine
            .as_ref()
            .ok_or_else(|| AudioError::Seek("no active audio engine".into()))?
            .seek_to_ms(position_ms)
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.queue.current().map(|entry| &entry.track)
    }

    pub fn remove(&mut self, occurrence_id: u64) -> bool {
        let was_current = self
            .queue
            .current()
            .is_some_and(|entry| entry.occurrence_id == occurrence_id);
        let removed = self.queue.remove(occurrence_id).is_some();
        if removed {
            self.local_sources.remove(&occurrence_id);
            self.remote_sources.remove(&occurrence_id);
            if let Some(order) = &mut self.unshuffled_order {
                order.retain(|id| *id != occurrence_id);
            }
            if was_current {
                self.stop();
            }
        }
        removed
    }

    /// Reorders by queue occurrence identity, preserving the selected occurrence.
    /// A manual edit becomes the order restored when shuffle is later disabled.
    pub fn reorder(&mut self, order: &[u64]) -> bool {
        if !self.queue.reorder(order) {
            return false;
        }
        if self.shuffle_enabled {
            self.unshuffled_order = Some(order.to_vec());
        }
        true
    }
}

fn source_extension(mime_type: &str) -> &'static str {
    match mime_type.split(';').next().unwrap_or(mime_type).trim() {
        "audio/mpeg" => "mp3",
        "audio/aac" | "audio/mp4a-latm" => "aac",
        "audio/mp4" => "m4a",
        "audio/webm" => "webm",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/wav" | "audio/wave" => "wav",
        _ => "audio",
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
            artwork_url: None,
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

    #[test]
    fn remote_queue_occurrences_keep_signed_urls_only_in_memory() {
        let mut session = PlaybackSession::default();
        let track = track("youtube:remote", "Remote track");
        let occurrence = session.enqueue_remote(
            track.clone(),
            "https://media.example/audio?sig=short-lived",
            "audio/webm; codecs=opus",
        );
        assert_eq!(session.queue().entries()[0].track, track);
        assert_eq!(
            session.remote_sources.get(&occurrence),
            Some(&(
                "https://media.example/audio?sig=short-lived".into(),
                "audio/webm; codecs=opus".into()
            ))
        );
        assert!(session.remove(occurrence));
        assert!(session.remote_sources.is_empty());
    }

    #[test]
    fn manual_reorder_preserves_current_occurrence_and_shuffle_restore_order() {
        let mut session = PlaybackSession::default();
        let first = session.enqueue_local(track("local:a", "A"), "a.wav");
        let second = session.enqueue_local(track("local:b", "B"), "b.wav");
        let third = session.enqueue_local(track("local:c", "C"), "c.wav");
        assert!(session.queue.select(second));
        session.set_shuffle(true, 77);
        let order = vec![third, second, first];
        assert!(session.reorder(&order));
        assert_eq!(session.queue().current().unwrap().occurrence_id, second);
        session.set_shuffle(false, 0);
        assert_eq!(
            session
                .queue()
                .entries()
                .iter()
                .map(|entry| entry.occurrence_id)
                .collect::<Vec<_>>(),
            order
        );
    }

    #[test]
    fn repeat_and_shuffle_controls_restore_queue_order() {
        let mut session = PlaybackSession::default();
        let first = session.enqueue_local(track("local:a", "A"), "a.wav");
        let second = session.enqueue_local(track("local:b", "B"), "b.wav");
        session.set_repeat_mode(RepeatMode::All);
        assert_eq!(session.repeat_mode(), RepeatMode::All);
        session.set_shuffle(true, 77);
        assert!(session.shuffle_enabled());
        session.set_shuffle(false, 0);
        assert!(!session.shuffle_enabled());
        assert_eq!(
            session
                .queue()
                .entries()
                .iter()
                .map(|entry| entry.occurrence_id)
                .collect::<Vec<_>>(),
            vec![first, second]
        );
    }

    #[test]
    fn shuffle_order_tracks_items_added_while_shuffle_is_enabled() {
        let mut session = PlaybackSession::default();
        let first = session.enqueue_local(track("local:a", "A"), "a.wav");
        let second = session.enqueue_local(track("local:b", "B"), "b.wav");
        assert!(session.queue.select(first));
        session.set_shuffle(true, 77);
        let third = session.enqueue_local(track("local:c", "C"), "c.wav");
        let inserted = session.insert_next_local(track("local:d", "D"), "d.wav");
        session.set_shuffle(false, 0);
        assert_eq!(
            session
                .queue()
                .entries()
                .iter()
                .map(|entry| entry.occurrence_id)
                .collect::<Vec<_>>(),
            vec![first, inserted, second, third]
        );
    }

    #[test]
    fn ended_queue_candidates_follow_repeat_and_fallback_order() {
        let mut session = PlaybackSession::default();
        let first = session.enqueue_local(track("local:a", "A"), "a.wav");
        let second = session.enqueue_local(track("local:b", "B"), "b.wav");
        let third = session.enqueue_local(track("local:c", "C"), "c.wav");
        assert!(session.queue.select(second));

        assert_eq!(session.ended_queue_candidates(), vec![third]);
        session.set_repeat_mode(RepeatMode::All);
        assert_eq!(session.ended_queue_candidates(), vec![third, first, second]);
        session.set_repeat_mode(RepeatMode::One);
        assert_eq!(session.ended_queue_candidates(), vec![second, third]);
    }

    #[test]
    fn ended_queue_candidates_start_at_front_when_no_occurrence_is_selected() {
        let mut session = PlaybackSession::default();
        let first = session.enqueue_local(track("local:a", "A"), "a.wav");
        session.enqueue_local(track("local:b", "B"), "b.wav");
        assert_eq!(session.ended_queue_candidates(), vec![first]);
        session.set_repeat_mode(RepeatMode::All);
        assert_eq!(session.ended_queue_candidates(), vec![first]);
    }
}
