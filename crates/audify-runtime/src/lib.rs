use std::{
    collections::{HashMap, HashSet},
    fs::File,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use audify_core::{
    AppDestination, AppNavigator, AppRoute, AppTab, BackAction, LyricLine, LyricsTimeline,
    MAX_SKIP_SEGMENTS_PER_TRACK, MusicProvider, ProviderError, QueueEntry, SkipSegment,
    SmartPlaylistCandidate, SmartPlaylistDefinition, SmartPlaylistEngine, SmartPlaylistListening,
    StreamVariant, Track, TrackId, normalize_skip_segments, rank_stream_variants,
};
use audify_playback::{PlaybackSession, RepeatMode};
use audify_providers::{ProviderInfo, ProviderManager, YouTubeAuth, YouTubeMusicProvider};
use audify_storage::{
    AudifyDatabase, CachedLyrics, DownloadRecord, HistoryRecord, PersistedPlaybackState, Playlist,
    SearchHistoryRecord, StorageError,
};

#[derive(Debug)]
pub enum RuntimeError {
    Storage(StorageError),
    Audio(audify_playback::AudioError),
    Provider(ProviderError),
    MissingTrack(TrackId),
    MissingSmartPlaylist(String),
}

impl From<StorageError> for RuntimeError {
    fn from(value: StorageError) -> Self {
        Self::Storage(value)
    }
}

impl From<audify_playback::AudioError> for RuntimeError {
    fn from(value: audify_playback::AudioError) -> Self {
        Self::Audio(value)
    }
}

impl From<ProviderError> for RuntimeError {
    fn from(value: ProviderError) -> Self {
        Self::Provider(value)
    }
}

pub type RuntimeResult<T> = Result<T, RuntimeError>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DownloadEvictionSummary {
    pub budget_bytes: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub removed_tracks: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppViewState {
    pub selected_tab: AppTab,
    pub destination: AppDestination,
    pub library: Vec<Track>,
    pub favorites: Vec<Track>,
    pub history: Vec<(Track, HistoryRecord)>,
    pub playlists: Vec<Playlist>,
    pub smart_playlists: Vec<SmartPlaylistDefinition>,
    pub downloads: Vec<DownloadRecord>,
    pub queue: Vec<QueueEntry>,
    pub current_occurrence_id: Option<u64>,
    pub current_track: Option<Track>,
    pub is_playing: bool,
    pub position_ms: u64,
    pub repeat_mode: RepeatMode,
    pub shuffle_enabled: bool,
    pub playback_speed: f32,
    pub lyrics: Vec<LyricLine>,
    pub active_lyric_index: Option<usize>,
    pub lyrics_offset_ms: i64,
    pub lyrics_speed_percent: i16,
    pub current_skip_segments: Vec<SkipSegment>,
    pub providers: Vec<ProviderInfo>,
}

/// Owns the persistent database, navigation state and playback session on the UI thread.
/// Platform-specific UI code dispatches user actions here and renders `view_state()`.
pub struct AppRuntime {
    database: AudifyDatabase,
    navigator: AppNavigator,
    playback: PlaybackSession,
    providers: ProviderManager,
    playback_speed: f32,
    restored_track_id: Option<TrackId>,
    restored_position_ms: u64,
    lyrics: LyricsTimeline,
    last_auto_skipped: Option<(TrackId, u64)>,
}

impl AppRuntime {
    pub fn new(database: AudifyDatabase) -> RuntimeResult<Self> {
        database.migrate_legacy_skip_segments_setting()?;
        let mut playback = PlaybackSession::default();
        let saved_state = database.load_playback_state()?;
        let playback_speed = if let Some(saved) = &saved_state {
            playback.set_repeat_mode(parse_repeat_mode(&saved.repeat_mode));
            playback.set_shuffle(saved.shuffle_enabled, saved.updated_at_ms);
            saved.playback_speed
        } else {
            1.0
        };
        let restored_track_id = saved_state
            .as_ref()
            .and_then(|saved| saved.track_id.clone());
        let restored_position_ms = saved_state.as_ref().map_or(0, |saved| saved.position_ms);
        let mut lyrics = LyricsTimeline::default();
        if let Some(offset) = database.get_setting("lyrics_offset_ms")?
            && let Ok(offset) = offset.parse::<i64>()
        {
            lyrics.set_offset_ms(offset);
        }
        if let Some(speed) = database.get_setting("lyrics_speed_percent")?
            && let Ok(speed) = speed.parse::<i16>()
        {
            let _ = lyrics.set_speed_percent(speed);
        }
        let app = Self {
            database,
            navigator: AppNavigator::default(),
            playback,
            providers: ProviderManager::with_youtube_and_jiosaavn(),
            playback_speed: if playback_speed.is_finite() && (0.5..=2.0).contains(&playback_speed) {
                playback_speed
            } else {
                1.0
            },
            restored_track_id,
            restored_position_ms,
            lyrics,
            last_auto_skipped: None,
        };
        app.reconcile_downloads()?;
        Ok(app)
    }

    pub fn database(&self) -> &AudifyDatabase {
        &self.database
    }
    pub fn navigator(&self) -> &AppNavigator {
        &self.navigator
    }
    pub fn playback(&self) -> &PlaybackSession {
        &self.playback
    }

    pub fn set_playback_volume(&mut self, volume: f32) {
        self.playback.set_volume(volume);
    }

    pub fn playback_volume(&self) -> f32 {
        self.playback.volume()
    }
    pub fn providers(&self) -> &ProviderManager {
        &self.providers
    }
    pub fn register_provider(&mut self, provider: Arc<dyn MusicProvider>) {
        self.providers.register(provider);
    }

    /// Replaces the anonymous YouTube adapter with one bound to a platform-owned
    /// signed-in session. Session cookies remain in memory and are not persisted.
    pub fn configure_youtube_session(&mut self, auth: YouTubeAuth) -> RuntimeResult<()> {
        let provider = YouTubeMusicProvider::with_auth(auth)?;
        self.providers.register(Arc::new(provider));
        Ok(())
    }

    /// Drops signed-in session material and returns YouTube to anonymous access.
    pub fn clear_youtube_session(&mut self) {
        self.providers
            .register(Arc::new(YouTubeMusicProvider::new()));
    }

    pub async fn search_provider(
        &self,
        provider_id: &str,
        query: &str,
    ) -> RuntimeResult<Vec<Track>> {
        let tracks = self.providers.search(provider_id, query).await?;
        for track in &tracks {
            self.database.save_track(track)?;
        }
        self.database.record_search_query(query, now_ms())?;
        Ok(tracks)
    }

    pub fn save_provider_tracks(&self, tracks: &[Track]) -> RuntimeResult<()> {
        for track in tracks {
            self.database.save_track(track)?;
        }
        Ok(())
    }

    pub async fn resolve_stream(&self, track: &Track) -> RuntimeResult<Vec<StreamVariant>> {
        Ok(self.providers.resolve_stream(track).await?)
    }

    /// Resolves and starts a provider stream directly through the Rust audio
    /// engine. The expiring URL is kept in the in-memory queue only; the
    /// persisted playback snapshot contains the stable track ID, never a URL.
    pub async fn play_provider_track(&mut self, track: &Track) -> RuntimeResult<u64> {
        let now = now_ms();
        let variants = rank_stream_variants(self.resolve_stream(track).await?, now);
        if variants.is_empty() {
            return Err(ProviderError::Unavailable.into());
        }
        let mut failures = Vec::new();
        for variant in variants {
            let mime_type = variant.mime_type.as_deref().unwrap_or("audio/mp4");
            match audify_playback::AudioEngine::prepare_url(
                &variant.url,
                format!("stream.{}", stream_extension(mime_type)),
            ) {
                Ok(prepared) => return self.play_provider_stream(track, variant, prepared),
                Err(error) => failures.push(error.to_string()),
            }
        }
        Err(ProviderError::Network(format!(
            "all provider renditions failed audio preparation: {}",
            failures.join("; ")
        ))
        .into())
    }

    pub fn play_provider_stream(
        &mut self,
        track: &Track,
        variant: StreamVariant,
        prepared: audify_playback::PreparedAudio,
    ) -> RuntimeResult<u64> {
        let now = now_ms();
        if !variant.url.starts_with("https://")
            || variant
                .expires_at_epoch_ms
                .is_some_and(|expires_at| expires_at <= now)
        {
            return Err(ProviderError::Unavailable.into());
        }
        self.database.save_track(track)?;
        let engine = audify_playback::AudioEngine::start_prepared(prepared)?;
        let occurrence = self.playback.play_remote_engine(
            track.clone(),
            variant.url,
            variant.mime_type.unwrap_or_else(|| "audio/mp4".into()),
            engine,
        );
        self.restored_track_id = Some(track.id.clone());
        self.restored_position_ms = 0;
        self.database.record_play(&track.id, now)?;
        self.persist_playback_state()?;
        Ok(occurrence)
    }

    pub async fn resolve_artwork(&self, track: &Track) -> RuntimeResult<Option<String>> {
        Ok(self.providers.resolve_artwork(track).await?)
    }

    /// Starts a provider track after its stream has been downloaded to the Rust cache.
    /// Provider URLs never enter SQLite; only the provider-qualified track and local cache path do.
    pub fn play_cached_provider_track(
        &mut self,
        track: &Track,
        cached_path: impl AsRef<Path>,
    ) -> RuntimeResult<u64> {
        self.record_completed_download(track, cached_path.as_ref())?;
        let occurrence = self.playback.enqueue_local(track.clone(), cached_path);
        self.playback.play_occurrence(occurrence)?;
        self.restored_track_id = Some(track.id.clone());
        self.restored_position_ms = 0;
        self.database.record_play(&track.id, now_ms())?;
        self.persist_playback_state()?;
        Ok(occurrence)
    }

    pub fn record_completed_download(
        &self,
        track: &Track,
        cached_path: &Path,
    ) -> RuntimeResult<()> {
        self.database.save_track(track)?;
        let bytes = std::fs::metadata(cached_path)
            .map_err(StorageError::Io)?
            .len();
        if bytes == 0 || !cached_path.is_file() {
            return Err(StorageError::InvalidValue(
                "completed download must be a non-empty regular file",
            )
            .into());
        }
        self.database.save_download(&DownloadRecord {
            track_id: track.id.clone(),
            destination: cached_path.to_string_lossy().into_owned(),
            state: "completed".into(),
            bytes_downloaded: bytes,
            total_bytes: Some(bytes),
        })?;
        Ok(())
    }

    /// Persist a provider download intent before a worker starts resolving its
    /// stream. If the process dies before a transfer sidecar exists, startup
    /// turns this queued record into an interrupted item that can be resumed.
    pub fn queue_provider_download(
        &self,
        track: &Track,
        cache_directory: &Path,
    ) -> RuntimeResult<bool> {
        self.database.save_track(track)?;
        if let Some(record) = self.database.load_download(&track.id)? {
            match record.state.as_str() {
                "completed" | "queued" | "downloading" => return Ok(false),
                // Keep the partial destination and validator metadata intact;
                // the provider downloader will resume from its sidecar.
                "interrupted" => return Ok(true),
                _ => {}
            }
        }
        std::fs::create_dir_all(cache_directory).map_err(StorageError::Io)?;
        let destination =
            cache_directory.join(format!("{}.queued", safe_download_name(&track.id.0)));
        self.database.save_download(&DownloadRecord {
            track_id: track.id.clone(),
            destination: destination.to_string_lossy().into_owned(),
            state: "queued".into(),
            bytes_downloaded: 0,
            total_bytes: None,
        })?;
        Ok(true)
    }

    /// Returns provider downloads that were queued or interrupted when the
    /// process last stopped. Tracks without persisted metadata are not retried.
    pub fn pending_provider_downloads(&self) -> RuntimeResult<Vec<Track>> {
        self.database
            .list_downloads()?
            .into_iter()
            .filter(|record| matches!(record.state.as_str(), "queued" | "interrupted"))
            .filter_map(|record| match self.database.load_track(&record.track_id) {
                Ok(Some(track)) => Some(Ok(track)),
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Marks the selected persisted jobs as active before their workers start.
    /// A subsequent process restart converts these rows back to interrupted.
    pub fn mark_provider_downloads_started(&self, tracks: &[Track]) -> RuntimeResult<()> {
        for track in tracks {
            let Some(mut record) = self.database.load_download(&track.id)? else {
                continue;
            };
            if matches!(record.state.as_str(), "queued" | "interrupted") {
                record.state = "downloading".into();
                self.database.save_download(&record)?;
            }
        }
        Ok(())
    }

    /// Stores the latest per-track transfer progress without persisting a
    /// provider URL. The final destination is replaced by the completed path
    /// only after the transfer has been verified and atomically finalized.
    pub fn update_download_progress(
        &self,
        track_id: &TrackId,
        bytes_downloaded: u64,
        total_bytes: Option<u64>,
    ) -> RuntimeResult<()> {
        let Some(mut record) = self.database.load_download(track_id)? else {
            return Err(RuntimeError::MissingTrack(track_id.clone()));
        };
        if !matches!(
            record.state.as_str(),
            "queued" | "downloading" | "interrupted"
        ) {
            return Ok(());
        }
        record.state = "downloading".into();
        record.bytes_downloaded = bytes_downloaded;
        record.total_bytes = total_bytes.filter(|total| *total >= bytes_downloaded);
        self.database.save_download(&record)?;
        Ok(())
    }

    /// Repairs download records after an interrupted process or missing cache
    /// file. Partial files are retained and their actual size is restored so a
    /// provider retry can resume; signed stream URLs are never persisted.
    pub fn reconcile_downloads(&self) -> RuntimeResult<usize> {
        let mut changed = 0;
        for mut record in self.database.list_downloads()? {
            let destination = Path::new(&record.destination);
            let partial = download_partial_path(destination);
            let next = match record.state.as_str() {
                "queued" => None,
                "completed" => match std::fs::metadata(destination) {
                    Ok(metadata) => {
                        let actual = metadata.len();
                        if !metadata.is_file()
                            || actual == 0
                            || actual != record.bytes_downloaded
                            || record.total_bytes.is_some_and(|total| total != actual)
                        {
                            Some(("corrupt", record.bytes_downloaded, record.total_bytes))
                        } else {
                            None
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        match std::fs::metadata(&partial) {
                            Ok(metadata) => {
                                Some(("interrupted", metadata.len(), record.total_bytes))
                            }
                            Err(partial_error)
                                if partial_error.kind() == std::io::ErrorKind::NotFound =>
                            {
                                Some(("missing", record.bytes_downloaded, record.total_bytes))
                            }
                            Err(partial_error) => {
                                return Err(StorageError::Io(partial_error).into());
                            }
                        }
                    }
                    Err(error) => return Err(StorageError::Io(error).into()),
                },
                "downloading" => match std::fs::metadata(&partial) {
                    Ok(metadata) => Some(("interrupted", metadata.len(), record.total_bytes)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        // The process can die after the durable running-state
                        // write but before the provider creates its partial.
                        Some(("interrupted", 0, record.total_bytes))
                    }
                    Err(error) => return Err(StorageError::Io(error).into()),
                },
                // A queued item may be interrupted before its provider has
                // created a partial file. Keep it resumable rather than
                // misclassifying an absent partial as a failed transfer.
                "interrupted" => match std::fs::metadata(&partial) {
                    Ok(metadata) => Some(("interrupted", metadata.len(), record.total_bytes)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => return Err(StorageError::Io(error).into()),
                },
                _ => None,
            };
            if let Some((state, bytes_downloaded, total_bytes)) = next
                && (record.state != state
                    || record.bytes_downloaded != bytes_downloaded
                    || record.total_bytes != total_bytes)
            {
                record.state = state.into();
                record.bytes_downloaded = bytes_downloaded;
                record.total_bytes = total_bytes;
                self.database.save_download(&record)?;
                changed += 1;
            }
        }
        Ok(changed)
    }

    /// Imports resumable partials left in the provider cache after a process
    /// death. Sidecars contain a stable track ID and HTTP validator, never a
    /// signed stream URL or authentication material.
    pub fn reconcile_downloads_in(&self, cache_directory: &Path) -> RuntimeResult<usize> {
        let entries = match std::fs::read_dir(cache_directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(StorageError::Io(error).into()),
        };
        let mut imported = 0;
        for entry in entries {
            let entry = entry.map_err(StorageError::Io)?;
            let metadata_path = entry.path();
            let Some(metadata_name) = metadata_path.file_name().and_then(|name| name.to_str())
            else {
                continue;
            };
            let Some(partial_name) = metadata_name.strip_suffix(".meta") else {
                continue;
            };
            let Some(destination_name) = partial_name.strip_suffix(".partial") else {
                continue;
            };
            let Ok(contents) = std::fs::read_to_string(&metadata_path) else {
                continue;
            };
            let Ok(metadata) = serde_json::from_str::<serde_json::Value>(&contents) else {
                continue;
            };
            let Some(track_id) = metadata.get("track_id").and_then(serde_json::Value::as_str)
            else {
                continue;
            };
            let track_id = TrackId(track_id.to_owned());
            if self.database.load_track(&track_id)?.is_none() {
                continue;
            }
            let partial_path = metadata_path.with_file_name(partial_name);
            let partial_metadata = match std::fs::metadata(&partial_path) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(StorageError::Io(error).into()),
            };
            let destination = metadata_path.with_file_name(destination_name);
            if self
                .database
                .load_download(&track_id)?
                .is_some_and(|record| record.state == "completed" && destination.is_file())
            {
                continue;
            }
            self.database.save_download(&DownloadRecord {
                track_id,
                destination: destination.to_string_lossy().into_owned(),
                state: "interrupted".into(),
                bytes_downloaded: partial_metadata.len(),
                total_bytes: metadata
                    .get("total_bytes")
                    .and_then(serde_json::Value::as_u64),
            })?;
            imported += 1;
        }
        Ok(imported + self.reconcile_downloads()?)
    }

    pub fn play_downloaded_track(&mut self, track_id: &TrackId) -> RuntimeResult<u64> {
        self.reconcile_downloads()?;
        let download = self
            .database
            .load_download(track_id)?
            .ok_or_else(|| RuntimeError::MissingTrack(track_id.clone()))?;
        if download.state != "completed" {
            return Err(RuntimeError::Storage(StorageError::InvalidValue(
                "download is not complete",
            )));
        }
        let path = Path::new(&download.destination);
        if !path.is_file() {
            return Err(RuntimeError::Storage(StorageError::InvalidValue(
                "downloaded audio file is missing",
            )));
        }
        self.play_local(track_id, path)
    }

    pub fn remove_download(&self, track_id: &TrackId) -> RuntimeResult<bool> {
        let Some(download) = self.database.load_download(track_id)? else {
            return Ok(false);
        };
        let path = Path::new(&download.destination);
        if path.is_file() {
            std::fs::remove_file(path).map_err(StorageError::Io)?;
        }
        let partial = download_partial_path(path);
        let metadata = download_partial_metadata_path(path);
        for artifact in [partial, metadata] {
            if artifact.is_file() {
                std::fs::remove_file(artifact).map_err(StorageError::Io)?;
            }
        }
        Ok(self.database.remove_download(track_id)?)
    }

    /// Evicts the least-recently-played completed/interrupted cache entries
    /// until the offline cache is within budget. Every queue occurrence is
    /// protected so an active or upcoming local source is never unlinked.
    pub fn evict_downloads_to_budget(
        &self,
        budget_bytes: u64,
    ) -> RuntimeResult<DownloadEvictionSummary> {
        self.reconcile_downloads()?;
        let downloads = self.database.list_downloads()?;
        let protected = self
            .playback
            .queue()
            .entries()
            .iter()
            .map(|entry| entry.track.id.clone())
            .collect::<HashSet<_>>();
        let history = self.database.load_history(usize::MAX)?;
        let last_played = history
            .into_iter()
            .map(|(_, record)| (record.track_id, record.last_played_at_ms))
            .collect::<HashMap<_, _>>();

        let mut usage = 0_u64;
        let mut candidates = Vec::new();
        for record in downloads {
            let path = Path::new(&record.destination);
            let cache_path = match record.state.as_str() {
                "completed" => path.to_path_buf(),
                "interrupted" => download_partial_path(path),
                _ => continue,
            };
            let size = match std::fs::metadata(&cache_path) {
                Ok(metadata) if metadata.is_file() => metadata.len(),
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(StorageError::Io(error).into()),
            };
            usage = usage.saturating_add(size);
            if !protected.contains(&record.track_id) {
                candidates.push((
                    record.state != "interrupted",
                    last_played.get(&record.track_id).copied().unwrap_or(0),
                    record.track_id,
                    size,
                ));
            }
        }

        let bytes_before = usage;
        candidates.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.cmp(&right.1))
                .then_with(|| left.2.0.cmp(&right.2.0))
        });
        let mut removed_tracks = 0;
        for (_, _, track_id, size) in candidates {
            if usage <= budget_bytes {
                break;
            }
            if self.remove_download(&track_id)? {
                usage = usage.saturating_sub(size);
                removed_tracks += 1;
            }
        }

        Ok(DownloadEvictionSummary {
            budget_bytes,
            bytes_before,
            bytes_after: usage,
            removed_tracks,
        })
    }

    pub fn select_tab(&mut self, tab: AppTab) {
        self.navigator.select_tab(tab);
    }
    pub fn open_route(&mut self, route: AppRoute) -> u64 {
        self.navigator.push(route)
    }
    pub fn back(&mut self) -> BackAction {
        self.navigator.pop()
    }

    pub fn toggle_favorite(&self, track_id: &TrackId, timestamp_ms: u64) -> RuntimeResult<bool> {
        let next = !self.database.is_favorite(track_id)?;
        self.database.set_favorite(track_id, next, timestamp_ms)?;
        Ok(next)
    }

    pub fn record_search_query(&self, query: &str, timestamp_ms: u64) -> RuntimeResult<()> {
        self.database.record_search_query(query, timestamp_ms)?;
        Ok(())
    }

    pub fn record_search_entity(&self, entity: &SearchHistoryRecord) -> RuntimeResult<()> {
        self.database.record_search_entity(entity)?;
        Ok(())
    }

    pub fn create_playlist(&self, name: &str) -> RuntimeResult<i64> {
        Ok(self.database.create_playlist(name)?)
    }

    pub fn rename_playlist(&self, playlist_id: i64, name: &str) -> RuntimeResult<bool> {
        Ok(self.database.rename_playlist(playlist_id, name)?)
    }

    pub fn move_playlist_track(
        &self,
        playlist_id: i64,
        from: usize,
        to: usize,
    ) -> RuntimeResult<bool> {
        Ok(self.database.move_playlist_track(playlist_id, from, to)?)
    }

    pub fn remove_playlist_track_at(&self, playlist_id: i64, index: usize) -> RuntimeResult<bool> {
        Ok(self.database.remove_playlist_track_at(playlist_id, index)?)
    }

    pub fn add_to_playlist(&self, playlist_id: i64, track_id: &TrackId) -> RuntimeResult<()> {
        self.database.add_to_playlist(playlist_id, track_id)?;
        Ok(())
    }

    pub fn remove_from_playlist(
        &self,
        playlist_id: i64,
        track_id: &TrackId,
    ) -> RuntimeResult<bool> {
        Ok(self.database.remove_from_playlist(playlist_id, track_id)?)
    }

    pub fn delete_playlist(&self, playlist_id: i64) -> RuntimeResult<bool> {
        Ok(self.database.delete_playlist(playlist_id)?)
    }

    pub fn save_smart_playlist(&self, definition: &SmartPlaylistDefinition) -> RuntimeResult<()> {
        self.database.save_smart_playlist(definition)?;
        Ok(())
    }

    pub fn set_smart_playlist_paused(&self, id: &str, paused: bool) -> RuntimeResult<bool> {
        let Some(mut definition) = self
            .database
            .load_smart_playlists()?
            .into_iter()
            .find(|definition| definition.id == id)
        else {
            return Ok(false);
        };
        definition.paused = paused;
        self.database.save_smart_playlist(&definition)?;
        Ok(true)
    }

    pub fn delete_smart_playlist(&self, id: &str) -> RuntimeResult<bool> {
        Ok(self.database.delete_smart_playlist(id)?)
    }

    pub fn evaluate_smart_playlist(
        &self,
        id: &str,
        now_epoch_seconds: u64,
    ) -> RuntimeResult<Vec<Track>> {
        let definition = self
            .database
            .load_smart_playlists()?
            .into_iter()
            .find(|definition| definition.id == id)
            .ok_or_else(|| RuntimeError::MissingSmartPlaylist(id.to_string()))?;
        let favorites = self.database.load_favorites()?;
        let history = self.database.load_history(500)?;
        let mut seen = std::collections::HashSet::new();
        let mut tracks = self.database.load_library()?.tracks().to_vec();
        tracks.extend(favorites.iter().cloned());
        tracks.extend(history.iter().map(|(track, _)| track.clone()));
        let candidates = tracks
            .into_iter()
            .filter(|track| seen.insert(track.id.0.clone()))
            .map(|track| {
                let metadata = self.database.load_track_metadata(&track.id).ok().flatten();
                SmartPlaylistCandidate {
                    artists: metadata
                        .as_ref()
                        .and_then(|metadata| metadata.artists_json.as_deref())
                        .map(parse_artist_names)
                        .unwrap_or_default(),
                    added_at_seconds: metadata
                        .and_then(|metadata| metadata.local_date_added_seconds),
                    track,
                }
            })
            .collect::<Vec<_>>();
        let liked_ids = favorites.iter().map(|track| track.id.0.clone()).collect();
        let recent_ids = history
            .iter()
            .map(|(track, _)| track.id.0.clone())
            .collect();
        let listening = history
            .iter()
            .map(|(track, record)| {
                (
                    track.id.0.clone(),
                    SmartPlaylistListening {
                        plays: record.play_count,
                        listened_ms: 0,
                        last_played_at_ms: Some(record.last_played_at_ms),
                    },
                )
            })
            .collect();
        Ok(SmartPlaylistEngine::evaluate(
            &definition,
            &candidates,
            &liked_ids,
            &recent_ids,
            now_epoch_seconds,
            &listening,
        ))
    }

    pub fn set_setting(&self, key: &str, value: &str) -> RuntimeResult<()> {
        self.database.set_setting(key, value)?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> RuntimeResult<Option<String>> {
        Ok(self.database.get_setting(key)?)
    }

    /// Returns normalized per-track skip ranges. Corrupt legacy settings fail closed.
    pub fn skip_segments_for_track(&self, track_id: &TrackId) -> RuntimeResult<Vec<SkipSegment>> {
        let Some(raw) = self.database.get_setting("rust_skip_segments_v1")? else {
            return Ok(Vec::new());
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Ok(Vec::new());
        };
        let Some(ranges) = value.get(&track_id.0).and_then(serde_json::Value::as_array) else {
            return Ok(Vec::new());
        };
        let segments = ranges
            .iter()
            .filter_map(|range| {
                let pair = range.as_array()?;
                if pair.len() != 2 {
                    return None;
                }
                Some(SkipSegment {
                    start_ms: pair[0].as_u64()?,
                    end_ms: pair[1].as_u64()?,
                })
            })
            .collect::<Vec<_>>();
        Ok(normalize_skip_segments(&segments)
            .into_iter()
            .take(MAX_SKIP_SEGMENTS_PER_TRACK)
            .collect())
    }

    /// Persists validated skip ranges in a versioned settings key, preserving other tracks.
    pub fn set_skip_segments_for_track(
        &self,
        track_id: &TrackId,
        segments: &[SkipSegment],
    ) -> RuntimeResult<()> {
        if segments.iter().any(|segment| !segment.is_valid()) {
            return Err(StorageError::InvalidValue(
                "skip ranges must contain only valid intervals",
            )
            .into());
        }
        let mut value = self
            .database
            .get_setting("rust_skip_segments_v1")?
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        let normalized = normalize_skip_segments(segments);
        if normalized.len() > MAX_SKIP_SEGMENTS_PER_TRACK {
            return Err(StorageError::InvalidValue(
                "skip ranges must contain at most 25 distinct intervals",
            )
            .into());
        }
        if normalized.is_empty() {
            value.remove(&track_id.0);
        } else {
            value.insert(
                track_id.0.clone(),
                serde_json::Value::Array(
                    normalized
                        .iter()
                        .map(|range| {
                            serde_json::Value::Array(vec![
                                range.start_ms.into(),
                                range.end_ms.into(),
                            ])
                        })
                        .collect(),
                ),
            );
        }
        self.database.set_setting(
            "rust_skip_segments_v1",
            &serde_json::Value::Object(value).to_string(),
        )?;
        Ok(())
    }

    pub fn set_lyrics(&mut self, lines: Vec<LyricLine>) {
        let offset = self.lyrics.offset_ms();
        let speed = self.lyrics.speed_percent();
        self.lyrics = LyricsTimeline::new(lines);
        self.lyrics.set_offset_ms(offset);
        let _ = self.lyrics.set_speed_percent(speed);
    }

    pub fn set_lyrics_for_track(
        &mut self,
        track_id: &TrackId,
        source: &str,
        lines: Vec<LyricLine>,
    ) -> RuntimeResult<()> {
        self.database.save_lyrics_cache(&CachedLyrics {
            track_id: track_id.clone(),
            source: source.to_owned(),
            lines: lines.clone(),
            fetched_at_ms: now_ms(),
        })?;
        self.set_lyrics(lines);
        Ok(())
    }

    /// Loads the last successfully fetched lyrics for offline use.
    pub fn restore_cached_lyrics(&mut self, track_id: &TrackId) -> RuntimeResult<Option<String>> {
        let Some(cached) = self.database.load_lyrics_cache(track_id)? else {
            return Ok(None);
        };
        let source = cached.source;
        self.set_lyrics(cached.lines);
        Ok(Some(source))
    }

    pub fn set_lyrics_offset(&mut self, offset_ms: i64) -> RuntimeResult<()> {
        self.lyrics.set_offset_ms(offset_ms);
        self.database
            .set_setting("lyrics_offset_ms", &offset_ms.to_string())?;
        Ok(())
    }

    pub fn set_lyrics_speed(&mut self, speed_percent: i16) -> RuntimeResult<bool> {
        if !self.lyrics.set_speed_percent(speed_percent) {
            return Ok(false);
        }
        self.database
            .set_setting("lyrics_speed_percent", &speed_percent.to_string())?;
        Ok(true)
    }

    pub fn show_listen_together_tab(&self) -> RuntimeResult<bool> {
        Ok(self
            .database
            .get_setting("show_listen_together_tab_v2")?
            .is_some_and(|value| value.eq_ignore_ascii_case("true")))
    }

    pub fn set_repeat_mode(&mut self, mode: RepeatMode) -> RuntimeResult<()> {
        self.playback.set_repeat_mode(mode);
        self.persist_playback_state()
    }

    pub fn set_shuffle(&mut self, enabled: bool) -> RuntimeResult<()> {
        self.playback.set_shuffle(enabled, now_ms());
        self.persist_playback_state()
    }

    pub fn enqueue_local(
        &mut self,
        track_id: &TrackId,
        path: impl AsRef<Path>,
    ) -> RuntimeResult<u64> {
        let track = self
            .database
            .load_track(track_id)?
            .ok_or_else(|| RuntimeError::MissingTrack(track_id.clone()))?;
        Ok(self.playback.enqueue_local(track, path))
    }

    pub fn play_local(&mut self, track_id: &TrackId, path: impl AsRef<Path>) -> RuntimeResult<u64> {
        let occurrence = self.enqueue_local(track_id, path)?;
        self.playback.play_occurrence(occurrence)?;
        self.restored_track_id = Some(track_id.clone());
        self.restored_position_ms = 0;
        self.database.record_play(track_id, now_ms())?;
        self.persist_playback_state()?;
        Ok(occurrence)
    }

    /// Plays a local library item using a descriptor opened through Android MediaStore/SAF.
    pub fn play_local_file(&mut self, track_id: &TrackId, file: File) -> RuntimeResult<u64> {
        let track = self
            .database
            .load_track(track_id)?
            .ok_or_else(|| RuntimeError::MissingTrack(track_id.clone()))?;
        let occurrence = self.playback.enqueue_local(track, "content-uri");
        self.playback.play_occurrence_with_file(occurrence, file)?;
        self.restored_track_id = Some(track_id.clone());
        self.restored_position_ms = 0;
        self.database.record_play(track_id, now_ms())?;
        self.persist_playback_state()?;
        Ok(occurrence)
    }

    pub fn pause(&mut self) -> RuntimeResult<()> {
        self.playback.pause();
        self.persist_playback_state()
    }

    pub fn resume(&mut self) -> RuntimeResult<()> {
        self.playback.resume();
        self.persist_playback_state()
    }

    pub fn seek_to_ms(&mut self, position_ms: u64) -> RuntimeResult<()> {
        self.playback.seek_to_ms(position_ms)?;
        self.last_auto_skipped = None;
        self.persist_playback_state()
    }

    /// Called by the UI's playback clock. Automatically jumps over the active
    /// half-open range once, while preserving pause/play state in the decoder.
    pub fn tick_playback(&mut self) -> RuntimeResult<bool> {
        // The decoder and output callback run independently of the UI thread.
        // Once the output ring drains, advance the queue here instead of
        // leaving the player in an ended state indefinitely.
        if self.playback.state() == audify_playback::EngineState::Ended {
            let _ = self.handle_track_ended()?;
            return Ok(true);
        }
        if !self.playback.is_playing() {
            return Ok(false);
        }
        let Some(track) = self.playback.current_track() else {
            return Ok(false);
        };
        let track_id = track.id.clone();
        let duration_ms = track.duration_ms;
        let position_ms = self.playback.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let segments = self.skip_segments_for_track(&track_id)?;
        let Some(segment) = audify_core::active_skip_segment(&segments, position_ms, duration_ms)
        else {
            if self
                .last_auto_skipped
                .as_ref()
                .is_some_and(|(last_track, start_ms)| {
                    last_track == &track_id && position_ms < *start_ms
                })
            {
                self.last_auto_skipped = None;
            }
            return Ok(false);
        };
        let key = (track_id, segment.start_ms);
        if self.last_auto_skipped.as_ref() == Some(&key) {
            return Ok(false);
        }
        self.playback.seek_to_ms(segment.end_ms)?;
        self.last_auto_skipped = Some(key);
        self.persist_playback_state()?;
        Ok(true)
    }

    pub fn play_next(&mut self) -> RuntimeResult<Option<u64>> {
        let occurrence = self.playback.play_next()?;
        if occurrence.is_some() {
            self.record_current_play()?;
        }
        Ok(occurrence)
    }

    pub fn play_previous(&mut self) -> RuntimeResult<Option<u64>> {
        let occurrence = self.playback.play_previous()?;
        if occurrence.is_some() {
            self.record_current_play()?;
        }
        Ok(occurrence)
    }

    pub fn play_queue_occurrence(&mut self, occurrence_id: u64) -> RuntimeResult<()> {
        self.playback.play_occurrence(occurrence_id)?;
        self.record_current_play()?;
        Ok(())
    }

    pub fn remove_queue_occurrence(&mut self, occurrence_id: u64) -> RuntimeResult<bool> {
        let removed = self.playback.remove(occurrence_id);
        if removed {
            self.restored_track_id = self.playback.current_track().map(|track| track.id.clone());
            self.restored_position_ms = 0;
            self.persist_playback_state()?;
        }
        Ok(removed)
    }

    pub fn move_queue_occurrence(
        &mut self,
        occurrence_id: u64,
        offset: i32,
    ) -> RuntimeResult<bool> {
        let mut order = self
            .playback
            .queue()
            .entries()
            .iter()
            .map(|entry| entry.occurrence_id)
            .collect::<Vec<_>>();
        let Some(index) = order.iter().position(|id| *id == occurrence_id) else {
            return Ok(false);
        };
        let target = index as i64 + i64::from(offset);
        if target < 0 || target >= order.len() as i64 || target == index as i64 {
            return Ok(false);
        }
        let id = order.remove(index);
        order.insert(target as usize, id);
        if !self.playback.reorder(&order) {
            return Ok(false);
        }
        self.persist_playback_state()?;
        Ok(true)
    }

    pub fn handle_track_ended(&mut self) -> RuntimeResult<Option<u64>> {
        let occurrence = self.playback.handle_track_ended()?;
        if occurrence.is_some() {
            self.record_current_play()?;
        }
        Ok(occurrence)
    }

    pub fn persist_playback_state(&self) -> RuntimeResult<()> {
        let current_track_id = self
            .playback
            .current_track()
            .map(|track| track.id.clone())
            .or_else(|| self.restored_track_id.clone());
        let position_ms = if self.playback.current_track().is_some() {
            self.playback.elapsed().as_millis().min(u64::MAX as u128) as u64
        } else {
            self.restored_position_ms
        };
        let state = PersistedPlaybackState {
            track_id: current_track_id,
            position_ms,
            repeat_mode: repeat_mode_name(self.playback.repeat_mode()).into(),
            shuffle_enabled: self.playback.shuffle_enabled(),
            playback_speed: self.playback_speed,
            updated_at_ms: now_ms(),
        };
        self.database.save_playback_state(&state)?;
        Ok(())
    }

    pub fn view_state(&self) -> RuntimeResult<AppViewState> {
        let library = self.database.load_library()?;
        let restored_track = match &self.restored_track_id {
            Some(track_id) => self.database.load_track(track_id)?,
            None => None,
        };
        let current_track = self.playback.current_track().cloned().or(restored_track);
        let current_skip_segments = match current_track.as_ref() {
            Some(track) => self.skip_segments_for_track(&track.id)?,
            None => Vec::new(),
        };
        let position_ms = if self.playback.current_track().is_some() {
            self.playback.elapsed().as_millis().min(u64::MAX as u128) as u64
        } else {
            self.restored_position_ms
        };
        Ok(AppViewState {
            selected_tab: self.navigator.selected_tab(),
            destination: self.navigator.destination(),
            library: library.tracks().to_vec(),
            favorites: self.database.load_favorites()?,
            // Match the legacy local-library history retention limit.
            history: self.database.load_history(500)?,
            playlists: self.database.list_playlists()?,
            smart_playlists: self.database.load_smart_playlists()?,
            downloads: self.database.list_downloads()?,
            queue: self.playback.queue().entries().to_vec(),
            current_occurrence_id: self
                .playback
                .queue()
                .current()
                .map(|entry| entry.occurrence_id),
            current_track,
            is_playing: self.playback.is_playing(),
            position_ms,
            repeat_mode: self.playback.repeat_mode(),
            shuffle_enabled: self.playback.shuffle_enabled(),
            playback_speed: self.playback_speed,
            lyrics: self.lyrics.lines().to_vec(),
            active_lyric_index: self.lyrics.active_line_index(position_ms),
            lyrics_offset_ms: self.lyrics.offset_ms(),
            lyrics_speed_percent: self.lyrics.speed_percent(),
            current_skip_segments,
            providers: self.providers.providers(),
        })
    }

    /// Searches the persisted local catalogue without mutating search history.
    /// Call `record_search_query` only when the user submits or selects a query.
    pub fn search_library(&self, query: &str) -> RuntimeResult<Vec<Track>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let query = query.to_lowercase();
        Ok(self
            .database
            .load_library()?
            .tracks()
            .iter()
            .filter(|track| {
                track.title.to_lowercase().contains(&query)
                    || track.artist.to_lowercase().contains(&query)
                    || track
                        .album
                        .as_deref()
                        .is_some_and(|album| album.to_lowercase().contains(&query))
            })
            .cloned()
            .collect())
    }

    fn record_current_play(&mut self) -> RuntimeResult<()> {
        if let Some(track) = self.playback.current_track() {
            let track_id = track.id.clone();
            self.restored_track_id = Some(track_id.clone());
            self.restored_position_ms = 0;
            self.database.record_play(&track_id, now_ms())?;
        }
        Ok(())
    }
}

fn parse_artist_names(raw: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| value.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|artist| {
            artist
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        })
        .collect()
}

fn parse_repeat_mode(value: &str) -> RepeatMode {
    match value.to_ascii_lowercase().as_str() {
        "one" => RepeatMode::One,
        "all" => RepeatMode::All,
        _ => RepeatMode::Off,
    }
}

fn repeat_mode_name(value: RepeatMode) -> &'static str {
    match value {
        RepeatMode::Off => "off",
        RepeatMode::One => "one",
        RepeatMode::All => "all",
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_millis().min(u64::MAX as u128) as u64
        })
}

fn stream_extension(mime_type: &str) -> &'static str {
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

fn download_partial_path(destination: &Path) -> std::path::PathBuf {
    let mut path = destination.as_os_str().to_os_string();
    path.push(".partial");
    path.into()
}

fn safe_download_name(track_id: &str) -> String {
    let name = track_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    if name.is_empty() {
        "track".into()
    } else {
        name
    }
}

fn download_partial_metadata_path(destination: &Path) -> std::path::PathBuf {
    let mut path = download_partial_path(destination).into_os_string();
    path.push(".meta");
    path.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use audify_providers::{SubsonicConfig, SubsonicProvider, YouTubeAuth};
    use audify_storage::TrackProviderMetadata;
    use std::time::Duration;

    fn track(id: &str) -> Track {
        Track {
            id: TrackId(id.into()),
            title: format!("Track {id}"),
            artist: "Test Artist".into(),
            album: Some("Test Album".into()),
            duration_ms: Some(180_000),
            artwork_url: None,
        }
    }

    fn runtime() -> AppRuntime {
        let database = AudifyDatabase::in_memory().unwrap();
        database.save_track(&track("local:one")).unwrap();
        AppRuntime::new(database).unwrap()
    }

    #[test]
    fn runtime_startup_migrates_legacy_skip_ranges_before_exposing_player_state() {
        let database = AudifyDatabase::in_memory().unwrap();
        database.save_track(&track("local:one")).unwrap();
        database
            .set_setting(
                "skip_segments_by_track",
                r#"{"local:one":[[12345,23456],[40000,50000]]}"#,
            )
            .unwrap();
        let mut app = AppRuntime::new(database).unwrap();
        app.restored_track_id = Some(TrackId("local:one".into()));
        assert_eq!(
            app.view_state().unwrap().current_skip_segments,
            vec![
                SkipSegment {
                    start_ms: 12_345,
                    end_ms: 23_456
                },
                SkipSegment {
                    start_ms: 40_000,
                    end_ms: 50_000
                },
            ]
        );
        assert!(app.get_setting("skip_segments_by_track").unwrap().is_some());
    }

    #[test]
    fn youtube_session_can_be_injected_and_cleared_without_persisting_cookie_material() {
        let mut app = runtime();
        app.configure_youtube_session(YouTubeAuth {
            cookie: "SAPISID=ephemeral-session-secret".into(),
            auth_user: "0".into(),
            page_id: None,
            visitor_data: None,
        })
        .unwrap();
        assert!(
            app.providers()
                .providers()
                .iter()
                .any(|provider| provider.id == "youtube")
        );
        assert_eq!(app.database().get_setting("youtube_cookie").unwrap(), None);
        app.clear_youtube_session();
        assert!(
            app.providers()
                .providers()
                .iter()
                .any(|provider| provider.id == "youtube")
        );
        assert_eq!(app.database().get_setting("youtube_cookie").unwrap(), None);
    }

    #[test]
    fn skip_ranges_round_trip_per_track_and_normalize_overlaps() {
        let app = runtime();
        let first = TrackId("local:one".into());
        let second = TrackId("local:two".into());
        app.set_skip_segments_for_track(
            &first,
            &[
                SkipSegment {
                    start_ms: 30_000,
                    end_ms: 45_000,
                },
                SkipSegment {
                    start_ms: 10_000,
                    end_ms: 30_000,
                },
            ],
        )
        .unwrap();
        app.set_skip_segments_for_track(
            &second,
            &[SkipSegment {
                start_ms: 5_000,
                end_ms: 8_000,
            }],
        )
        .unwrap();
        assert_eq!(
            app.skip_segments_for_track(&first).unwrap(),
            vec![SkipSegment {
                start_ms: 10_000,
                end_ms: 45_000
            }]
        );
        assert_eq!(
            app.skip_segments_for_track(&second).unwrap(),
            vec![SkipSegment {
                start_ms: 5_000,
                end_ms: 8_000
            }]
        );
        app.set_skip_segments_for_track(&first, &[]).unwrap();
        assert!(app.skip_segments_for_track(&first).unwrap().is_empty());
        assert_eq!(app.skip_segments_for_track(&second).unwrap().len(), 1);
    }

    #[test]
    fn player_view_exposes_skip_ranges_for_the_restored_current_track() {
        let mut app = runtime();
        let id = TrackId("local:one".into());
        let ranges = [SkipSegment {
            start_ms: 12_000,
            end_ms: 18_000,
        }];
        app.set_skip_segments_for_track(&id, &ranges).unwrap();
        app.restored_track_id = Some(id);
        assert_eq!(app.view_state().unwrap().current_skip_segments, ranges);
    }

    #[test]
    fn skip_ranges_reject_invalid_or_excessive_edits_without_overwriting_saved_state() {
        let app = runtime();
        let id = TrackId("local:one".into());
        let saved = [SkipSegment {
            start_ms: 1_000,
            end_ms: 2_000,
        }];
        app.set_skip_segments_for_track(&id, &saved).unwrap();
        assert!(
            app.set_skip_segments_for_track(
                &id,
                &[SkipSegment {
                    start_ms: 3_000,
                    end_ms: 3_000
                }]
            )
            .is_err()
        );
        let excessive = (0..=MAX_SKIP_SEGMENTS_PER_TRACK)
            .map(|index| SkipSegment {
                start_ms: index as u64 * 2_000,
                end_ms: index as u64 * 2_000 + 1_000,
            })
            .collect::<Vec<_>>();
        assert!(app.set_skip_segments_for_track(&id, &excessive).is_err());
        assert_eq!(app.skip_segments_for_track(&id).unwrap(), saved);
    }

    #[test]
    fn skip_range_limit_applies_after_overlap_normalization() {
        let app = runtime();
        let id = TrackId("local:one".into());
        let overlapping = (0..=MAX_SKIP_SEGMENTS_PER_TRACK)
            .map(|index| SkipSegment {
                start_ms: index as u64 * 10,
                end_ms: 10_000 + index as u64,
            })
            .collect::<Vec<_>>();
        app.set_skip_segments_for_track(&id, &overlapping).unwrap();
        assert_eq!(
            app.skip_segments_for_track(&id).unwrap(),
            vec![SkipSegment {
                start_ms: 0,
                end_ms: 10_025
            }]
        );
    }

    #[test]
    fn malformed_skip_settings_fail_closed_and_are_repaired_on_next_save() {
        let app = runtime();
        let id = TrackId("local:one".into());
        app.set_setting("rust_skip_segments_v1", "not-json")
            .unwrap();
        assert!(app.skip_segments_for_track(&id).unwrap().is_empty());
        app.set_skip_segments_for_track(
            &id,
            &[SkipSegment {
                start_ms: 100,
                end_ms: 200,
            }],
        )
        .unwrap();
        assert_eq!(app.skip_segments_for_track(&id).unwrap()[0].end_ms, 200);
    }

    #[test]
    fn navigation_routes_are_reflected_in_the_app_view_state() {
        let mut app = runtime();
        app.select_tab(AppTab::Library);
        app.open_route(AppRoute::Search);
        app.open_route(AppRoute::NowPlaying);
        assert_eq!(
            app.view_state().unwrap().destination,
            AppDestination::Route(app.navigator().routes().last().unwrap().clone())
        );
        assert_eq!(app.back(), BackAction::RoutePopped);
        assert_eq!(
            app.view_state().unwrap().destination,
            AppDestination::Route(app.navigator().routes().last().unwrap().clone())
        );
        assert_eq!(app.back(), BackAction::RoutePopped);
        assert_eq!(
            app.view_state().unwrap().destination,
            AppDestination::Tab(AppTab::Library)
        );
    }

    #[test]
    fn local_playlist_route_is_addressable_and_back_returns_to_library() {
        let mut app = runtime();
        let playlist_id = app.create_playlist("Library mix").unwrap();
        app.select_tab(AppTab::Library);
        app.open_route(AppRoute::LocalPlaylist { playlist_id });
        assert_eq!(
            app.view_state().unwrap().destination,
            AppDestination::Route(app.navigator().routes().last().unwrap().clone())
        );
        assert_eq!(
            app.navigator().visible_route(),
            Some(&AppRoute::LocalPlaylist { playlist_id })
        );
        assert_eq!(app.back(), BackAction::RoutePopped);
        assert_eq!(
            app.view_state().unwrap().destination,
            AppDestination::Tab(AppTab::Library)
        );
    }

    #[test]
    fn favorite_and_search_actions_update_persistent_view_state() {
        let app = runtime();
        let id = TrackId("local:one".into());
        assert!(app.toggle_favorite(&id, 100).unwrap());
        app.record_search_query("lofi", 200).unwrap();
        app.record_search_entity(&SearchHistoryRecord {
            id: "local:one".into(),
            title: "Track local:one".into(),
            subtitle: "Test Artist".into(),
            artwork_url: None,
            entity_type: "TRACK".into(),
            timestamp_ms: 300,
        })
        .unwrap();
        let view = app.view_state().unwrap();
        assert_eq!(view.favorites.len(), 1);
        assert_eq!(view.favorites[0].id, id);
        assert_eq!(app.database().load_search_queries().unwrap(), vec!["lofi"]);
        assert_eq!(
            app.database().load_search_history().unwrap()[0].id,
            "local:one"
        );
    }

    #[test]
    fn history_route_uses_the_persisted_recent_first_library_history() {
        let mut app = runtime();
        let first = TrackId("local:one".into());
        app.database().record_play(&first, 100).unwrap();
        app.database().record_play(&first, 300).unwrap();
        app.open_route(AppRoute::History);
        let state = app.view_state().unwrap();
        assert_eq!(state.history.len(), 1);
        assert_eq!(state.history[0].0.id, first);
        assert_eq!(state.history[0].1.play_count, 2);
        assert_eq!(state.history[0].1.last_played_at_ms, 300);
        assert_eq!(
            state.destination,
            AppDestination::Route(app.navigator().routes().last().unwrap().clone())
        );
    }

    #[test]
    fn favorites_route_exposes_persisted_likes_and_returns_to_library() {
        let mut app = runtime();
        let track_id = TrackId("local:one".into());
        app.toggle_favorite(&track_id, 500).unwrap();
        app.select_tab(AppTab::Library);
        app.open_route(AppRoute::Favorites);
        let state = app.view_state().unwrap();
        assert_eq!(state.favorites.len(), 1);
        assert_eq!(state.favorites[0].id, track_id);
        assert_eq!(app.back(), BackAction::RoutePopped);
        assert_eq!(
            app.view_state().unwrap().destination,
            AppDestination::Tab(AppTab::Library)
        );
    }

    #[test]
    fn smart_playlist_rules_persist_pause_and_evaluate_against_local_library_signals() {
        let app = runtime();
        let id = TrackId("local:one".into());
        app.toggle_favorite(&id, 100).unwrap();
        let definition = SmartPlaylistDefinition {
            id: "liked-mix".into(),
            title: "Liked mix".into(),
            liked_only: true,
            ..SmartPlaylistDefinition::default()
        };
        app.save_smart_playlist(&definition).unwrap();
        assert_eq!(app.view_state().unwrap().smart_playlists, vec![definition]);
        let evaluated = app.evaluate_smart_playlist("liked-mix", 1_000).unwrap();
        assert_eq!(
            evaluated
                .iter()
                .map(|track| track.id.clone())
                .collect::<Vec<_>>(),
            vec![id.clone()]
        );
        assert!(app.set_smart_playlist_paused("liked-mix", true).unwrap());
        assert!(
            app.evaluate_smart_playlist("liked-mix", 1_000)
                .unwrap()
                .is_empty()
        );
        assert!(app.delete_smart_playlist("liked-mix").unwrap());
        assert!(app.view_state().unwrap().smart_playlists.is_empty());
    }

    #[test]
    fn smart_playlist_artist_and_added_date_rules_use_persisted_track_metadata() {
        let database = AudifyDatabase::in_memory().unwrap();
        let song = track("local:one");
        database.save_track(&song).unwrap();
        database
            .save_track_metadata(&TrackProviderMetadata {
                track_id: song.id.clone(),
                artist_id: None,
                artists_json: Some(
                    serde_json::json!([{"name":"Guest Artist","browseId":"artist:guest"}])
                        .to_string(),
                ),
                album_id: None,
                is_video: false,
                is_video_origin: false,
                set_video_id: None,
                local_date_added_seconds: None,
            })
            .unwrap();
        let now = now_ms() / 1000;
        database
            .save_track_added_at(&song.id, now.saturating_sub(2 * 86_400))
            .unwrap();
        let app = AppRuntime::new(database).unwrap();
        let definition = SmartPlaylistDefinition {
            id: "guest-artist-mix".into(),
            title: "Guest artist mix".into(),
            artists: vec!["Guest Artist".into()],
            added_within_days: Some(7),
            ..SmartPlaylistDefinition::default()
        };
        app.save_smart_playlist(&definition).unwrap();
        assert_eq!(
            app.evaluate_smart_playlist(&definition.id, now).unwrap(),
            vec![song.clone()]
        );

        let mut older_than_window = definition;
        older_than_window.added_within_days = Some(1);
        app.save_smart_playlist(&older_than_window).unwrap();
        assert!(
            app.evaluate_smart_playlist(&older_than_window.id, now)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn repeat_and_shuffle_preferences_restore_from_sqlite() {
        let database = AudifyDatabase::in_memory().unwrap();
        database
            .save_playback_state(&PersistedPlaybackState {
                track_id: Some(TrackId("local:one".into())),
                position_ms: 1200,
                repeat_mode: "all".into(),
                shuffle_enabled: true,
                playback_speed: 1.0,
                updated_at_ms: 500,
            })
            .unwrap();
        let mut app = AppRuntime::new(database).unwrap();
        let view = app.view_state().unwrap();
        assert_eq!(view.repeat_mode, RepeatMode::All);
        assert!(view.shuffle_enabled);
        app.set_repeat_mode(RepeatMode::One).unwrap();
        let saved = app.database().load_playback_state().unwrap().unwrap();
        assert_eq!(saved.track_id, Some(TrackId("local:one".into())));
        assert_eq!(saved.position_ms, 1200);
        assert_eq!(saved.repeat_mode, "one");
        assert!(saved.shuffle_enabled);
    }

    #[test]
    fn saved_track_and_position_are_restored_into_the_view_state() {
        let database = AudifyDatabase::in_memory().unwrap();
        database.save_track(&track("local:one")).unwrap();
        database
            .save_playback_state(&PersistedPlaybackState {
                track_id: Some(TrackId("local:one".into())),
                position_ms: 42_500,
                repeat_mode: "off".into(),
                shuffle_enabled: false,
                playback_speed: 1.0,
                updated_at_ms: 500,
            })
            .unwrap();
        let app = AppRuntime::new(database).unwrap();
        let view = app.view_state().unwrap();
        assert_eq!(view.current_track.unwrap().id, TrackId("local:one".into()));
        assert_eq!(view.position_ms, 42_500);
        assert!(!view.is_playing);
    }

    #[test]
    fn local_search_matches_title_artist_and_album_case_insensitively() {
        let app = runtime();
        assert_eq!(app.search_library("TRACK LOCAL").unwrap().len(), 1);
        assert_eq!(app.search_library("test artist").unwrap().len(), 1);
        assert_eq!(app.search_library("test album").unwrap().len(), 1);
        assert!(app.search_library("missing").unwrap().is_empty());
        assert!(app.search_library("  ").unwrap().is_empty());
    }

    #[test]
    fn registered_provider_status_is_exposed_to_the_app_view() {
        let mut app = runtime();
        let provider = SubsonicProvider::new(SubsonicConfig::new(
            "https://music.example.invalid",
            "user",
            "secret",
        ))
        .unwrap();
        app.register_provider(Arc::new(provider));
        let view = app.view_state().unwrap();
        assert_eq!(view.providers.len(), 3);
        let subsonic = view
            .providers
            .iter()
            .find(|provider| provider.id == "subsonic")
            .unwrap();
        let jiosaavn = view
            .providers
            .iter()
            .find(|provider| provider.id == "jiosaavn")
            .unwrap();
        let youtube = view
            .providers
            .iter()
            .find(|provider| provider.id == "youtube")
            .unwrap();
        assert!(subsonic.configured);
        assert!(jiosaavn.configured);
        assert!(youtube.configured);
    }

    #[test]
    fn lyrics_offset_speed_and_active_line_are_integrated_with_runtime_state() {
        let database = AudifyDatabase::in_memory().unwrap();
        database.save_track(&track("local:one")).unwrap();
        database
            .save_playback_state(&PersistedPlaybackState {
                track_id: Some(TrackId("local:one".into())),
                position_ms: 1_500,
                repeat_mode: "off".into(),
                shuffle_enabled: false,
                playback_speed: 1.0,
                updated_at_ms: 500,
            })
            .unwrap();
        let mut app = AppRuntime::new(database).unwrap();
        app.set_lyrics(vec![
            LyricLine {
                start_ms: 2_000,
                text: "second line".into(),
                words: vec![],
            },
            LyricLine {
                start_ms: 1_000,
                text: "first line".into(),
                words: vec![],
            },
        ]);
        app.set_lyrics_offset(250).unwrap();
        assert!(app.set_lyrics_speed(110).unwrap());
        assert!(!app.set_lyrics_speed(151).unwrap());
        let view = app.view_state().unwrap();
        assert_eq!(view.lyrics.len(), 2);
        assert_eq!(view.lyrics[0].text, "first line");
        assert_eq!(view.lyrics_offset_ms, 250);
        assert_eq!(view.lyrics_speed_percent, 110);
        assert_eq!(view.active_lyric_index, Some(0));
        assert_eq!(
            app.database()
                .get_setting("lyrics_offset_ms")
                .unwrap()
                .as_deref(),
            Some("250")
        );
        assert_eq!(
            app.database()
                .get_setting("lyrics_speed_percent")
                .unwrap()
                .as_deref(),
            Some("110")
        );
    }

    #[test]
    fn lyrics_are_cached_per_track_and_can_be_restored_offline() {
        let mut app = runtime();
        let id = TrackId("local:one".into());
        let lines = vec![LyricLine {
            start_ms: 1_250,
            text: "cached line".into(),
            words: vec![audify_core::LyricWord {
                start_ms: 1_250,
                end_ms: 1_800,
                text: "cached".into(),
            }],
        }];
        app.set_lyrics_for_track(&id, "lrc.red", lines.clone())
            .unwrap();
        app.set_lyrics(Vec::new());
        assert_eq!(app.view_state().unwrap().lyrics, Vec::new());
        assert_eq!(
            app.restore_cached_lyrics(&id).unwrap().as_deref(),
            Some("lrc.red")
        );
        assert_eq!(app.view_state().unwrap().lyrics, lines);
    }

    #[test]
    fn playlist_actions_round_trip_through_runtime() {
        let app = runtime();
        let playlist_id = app.create_playlist("Road Trip").unwrap();
        let track_id = TrackId("local:one".into());
        app.add_to_playlist(playlist_id, &track_id).unwrap();
        let view = app.view_state().unwrap();
        assert_eq!(view.playlists.len(), 1);
        assert_eq!(view.playlists[0].track_ids, vec![track_id.clone()]);
        assert!(app.remove_from_playlist(playlist_id, &track_id).unwrap());
        assert!(app.delete_playlist(playlist_id).unwrap());
    }

    #[test]
    fn play_request_for_missing_track_fails_without_mutating_the_queue() {
        let mut app = runtime();
        let result = app.enqueue_local(&TrackId("missing".into()), "missing.mp3");
        assert!(matches!(result, Err(RuntimeError::MissingTrack(_))));
        assert!(app.view_state().unwrap().queue.is_empty());
    }

    #[test]
    fn enqueue_local_uses_the_persisted_track_and_retains_queue_occurrence_identity() {
        let mut app = runtime();
        let occurrence = app
            .enqueue_local(&TrackId("local:one".into()), "music/one.flac")
            .unwrap();
        let view = app.view_state().unwrap();
        assert_eq!(view.queue.len(), 1);
        assert_eq!(view.queue[0].occurrence_id, occurrence);
        assert_eq!(view.queue[0].track.title, "Track local:one");
        assert_eq!(view.queue[0].track.artwork_url, None);
    }

    #[test]
    fn playlist_rename_and_occurrence_reordering_are_persisted() {
        let app = runtime();
        let id = app.create_playlist("Road trip").unwrap();
        app.add_to_playlist(id, &TrackId("local:one".into()))
            .unwrap();
        app.add_to_playlist(id, &TrackId("local:one".into()))
            .unwrap();
        app.rename_playlist(id, "  Night drive  ").unwrap();
        assert!(app.move_playlist_track(id, 1, 0).unwrap());
        let playlist = app.database().load_playlist(id).unwrap().unwrap();
        assert_eq!(playlist.name, "Night drive");
        assert_eq!(playlist.track_ids.len(), 2);
        assert_eq!(playlist.track_ids[0].0, "local:one");
        assert_eq!(playlist.track_ids[1].0, "local:one");
    }

    #[test]
    fn playlist_reordering_rejects_out_of_range_positions_without_mutation() {
        let app = runtime();
        let id = app.create_playlist("Road trip").unwrap();
        app.add_to_playlist(id, &TrackId("local:one".into()))
            .unwrap();
        assert!(!app.move_playlist_track(id, 0, 1).unwrap());
        assert!(!app.move_playlist_track(id, 1, 0).unwrap());
        assert_eq!(
            app.database().load_playlist(id).unwrap().unwrap().track_ids,
            vec![TrackId("local:one".into())]
        );
    }

    #[test]
    fn playlist_removal_targets_one_duplicate_occurrence() {
        let app = runtime();
        let id = app.create_playlist("Duplicates").unwrap();
        app.add_to_playlist(id, &TrackId("local:one".into()))
            .unwrap();
        app.add_to_playlist(id, &TrackId("local:one".into()))
            .unwrap();
        assert!(app.remove_playlist_track_at(id, 1).unwrap());
        assert!(!app.remove_playlist_track_at(id, 1).unwrap());
        assert_eq!(
            app.database().load_playlist(id).unwrap().unwrap().track_ids,
            vec![TrackId("local:one".into())]
        );
    }

    #[test]
    fn optional_listen_together_tab_respects_the_legacy_setting_key() {
        let app = runtime();
        assert!(!app.show_listen_together_tab().unwrap());
        app.set_setting("show_listen_together_tab_v2", "true")
            .unwrap();
        assert!(app.show_listen_together_tab().unwrap());
    }

    #[test]
    fn settings_controls_round_trip_through_the_rust_owned_store() {
        let app = runtime();
        app.set_setting("theme_mode", "LIGHT").unwrap();
        app.set_setting("wifi_only_downloads", "false").unwrap();
        app.set_setting("auto_download_liked_songs", "true")
            .unwrap();
        assert_eq!(
            app.get_setting("theme_mode").unwrap().as_deref(),
            Some("LIGHT")
        );
        assert_eq!(
            app.get_setting("wifi_only_downloads").unwrap().as_deref(),
            Some("false")
        );
        assert_eq!(
            app.get_setting("auto_download_liked_songs")
                .unwrap()
                .as_deref(),
            Some("true")
        );
    }

    #[test]
    fn runtime_elapsed_is_zero_without_an_active_audio_engine() {
        let app = runtime();
        assert_eq!(app.playback().elapsed(), Duration::ZERO);
        assert!(!app.view_state().unwrap().is_playing);
    }

    #[test]
    fn completed_provider_download_is_persisted_without_persisting_stream_credentials() {
        let app = runtime();
        let track = track("jiosaavn:download-1");
        let path =
            std::env::temp_dir().join(format!("audify-download-test-{}.m4a", std::process::id()));
        std::fs::write(&path, b"test audio payload").unwrap();
        app.record_completed_download(&track, &path).unwrap();
        let record = app.database().load_download(&track.id).unwrap().unwrap();
        assert_eq!(record.state, "completed");
        assert_eq!(record.bytes_downloaded, 18);
        assert_eq!(record.total_bytes, Some(18));
        assert_eq!(record.destination, path.to_string_lossy());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn startup_reconciles_missing_and_corrupt_completed_downloads() {
        let database = AudifyDatabase::in_memory().unwrap();
        let missing = track("jiosaavn:missing-download");
        let corrupt = track("jiosaavn:corrupt-download");
        database.save_track(&missing).unwrap();
        database.save_track(&corrupt).unwrap();
        let missing_path = std::env::temp_dir().join(format!(
            "audify-missing-{}-{}.m4a",
            std::process::id(),
            now_ms()
        ));
        let corrupt_path = std::env::temp_dir().join(format!(
            "audify-corrupt-{}-{}.m4a",
            std::process::id(),
            now_ms()
        ));
        std::fs::write(&corrupt_path, b"bad").unwrap();
        for (track, path) in [(&missing, &missing_path), (&corrupt, &corrupt_path)] {
            database
                .save_download(&DownloadRecord {
                    track_id: track.id.clone(),
                    destination: path.to_string_lossy().into_owned(),
                    state: "completed".into(),
                    bytes_downloaded: 8,
                    total_bytes: Some(8),
                })
                .unwrap();
        }
        let app = AppRuntime::new(database).unwrap();
        assert_eq!(
            app.database()
                .load_download(&missing.id)
                .unwrap()
                .unwrap()
                .state,
            "missing"
        );
        assert_eq!(
            app.database()
                .load_download(&corrupt.id)
                .unwrap()
                .unwrap()
                .state,
            "corrupt"
        );
        let _ = std::fs::remove_file(corrupt_path);
    }

    #[test]
    fn startup_recovers_interrupted_download_size_and_removal_cleans_partial_files() {
        let database = AudifyDatabase::in_memory().unwrap();
        let track = track("jiosaavn:interrupted-download");
        database.save_track(&track).unwrap();
        let destination = std::env::temp_dir().join(format!(
            "audify-interrupted-{}-{}.m4a",
            std::process::id(),
            now_ms()
        ));
        let partial = download_partial_path(&destination);
        let metadata = download_partial_metadata_path(&destination);
        std::fs::write(&partial, b"partial").unwrap();
        std::fs::write(&metadata, "etag:\"stable\"").unwrap();
        database
            .save_download(&DownloadRecord {
                track_id: track.id.clone(),
                destination: destination.to_string_lossy().into_owned(),
                state: "downloading".into(),
                bytes_downloaded: 2,
                total_bytes: Some(10),
            })
            .unwrap();

        let app = AppRuntime::new(database).unwrap();
        let recovered = app.database().load_download(&track.id).unwrap().unwrap();
        assert_eq!(recovered.state, "interrupted");
        assert_eq!(recovered.bytes_downloaded, 7);
        assert!(app.remove_download(&track.id).unwrap());
        assert!(!partial.exists());
        assert!(!metadata.exists());
    }

    #[test]
    fn queued_download_intent_is_restored_and_running_jobs_become_resumable() {
        let database = AudifyDatabase::in_memory().unwrap();
        let app = AppRuntime::new(database).unwrap();
        let track = track("youtube:queued-before-transfer");
        let cache = std::env::temp_dir().join(format!(
            "audify-queued-cache-{}-{}",
            std::process::id(),
            now_ms()
        ));
        assert!(app.queue_provider_download(&track, &cache).unwrap());
        let queued = app.database().load_download(&track.id).unwrap().unwrap();
        assert_eq!(queued.state, "queued");
        assert_eq!(queued.bytes_downloaded, 0);
        assert!(
            queued
                .destination
                .ends_with("youtube_queued-before-transfer.queued")
        );
        assert!(!app.queue_provider_download(&track, &cache).unwrap());

        // Jobs that never started remain queued for automatic startup draining.
        assert_eq!(app.reconcile_downloads().unwrap(), 0);
        let restored = app.database().load_download(&track.id).unwrap().unwrap();
        assert_eq!(restored.state, "queued");
        assert_eq!(restored.bytes_downloaded, 0);
        assert!(!app.queue_provider_download(&track, &cache).unwrap());
        assert_eq!(
            app.database()
                .load_download(&track.id)
                .unwrap()
                .unwrap()
                .state,
            "queued",
            "re-enqueue must not overwrite a persisted queued record"
        );
        assert_eq!(
            app.pending_provider_downloads().unwrap(),
            vec![track.clone()]
        );
        app.update_download_progress(&track.id, 4096, Some(8192))
            .unwrap();
        let progress = app.database().load_download(&track.id).unwrap().unwrap();
        assert_eq!(progress.state, "downloading");
        assert_eq!(progress.bytes_downloaded, 4096);
        assert_eq!(progress.total_bytes, Some(8192));
        app.mark_provider_downloads_started(std::slice::from_ref(&track))
            .unwrap();
        assert_eq!(app.reconcile_downloads().unwrap(), 1);
        assert_eq!(
            app.database()
                .load_download(&track.id)
                .unwrap()
                .unwrap()
                .state,
            "interrupted"
        );
        assert_eq!(app.pending_provider_downloads().unwrap(), vec![track]);
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn cache_scan_imports_provider_partial_sidecars_for_resume() {
        let database = AudifyDatabase::in_memory().unwrap();
        let track = track("jiosaavn:resume-after-restart");
        database.save_track(&track).unwrap();
        let cache = std::env::temp_dir().join(format!(
            "audify-resume-cache-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&cache).unwrap();
        let destination = cache.join("jiosaavn_resume.m4a");
        let partial = download_partial_path(&destination);
        let metadata = download_partial_metadata_path(&destination);
        std::fs::write(&partial, b"partial-data").unwrap();
        std::fs::write(
            &metadata,
            serde_json::json!({
                "track_id": track.id.0,
                "total_bytes": 100,
                "validator_header": "etag",
                "validator_value": "\"stable\""
            })
            .to_string(),
        )
        .unwrap();

        let app = AppRuntime::new(database).unwrap();
        assert_eq!(app.reconcile_downloads_in(&cache).unwrap(), 1);
        let recovered = app.database().load_download(&track.id).unwrap().unwrap();
        assert_eq!(recovered.state, "interrupted");
        assert_eq!(recovered.bytes_downloaded, 12);
        assert_eq!(recovered.total_bytes, Some(100));
        assert!(app.remove_download(&track.id).unwrap());
        assert!(!partial.exists());
        assert!(!metadata.exists());
        let _ = std::fs::remove_dir(cache);
    }

    #[test]
    fn downloaded_tracks_are_listed_playable_offline_and_removable() {
        let mut app = runtime();
        let track = track("local:one");
        let path =
            std::env::temp_dir().join(format!("audify-offline-test-{}.wav", std::process::id()));
        let pcm = [0x00_u8, 0x00, 0xff, 0x7f, 0x00, 0x80, 0x00, 0x00];
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36_u32 + pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&44_100_u32.to_le_bytes());
        wav.extend_from_slice(&176_400_u32.to_le_bytes());
        wav.extend_from_slice(&4_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);
        std::fs::write(&path, wav).unwrap();
        app.record_completed_download(&track, &path).unwrap();
        let view = app.view_state().unwrap();
        assert_eq!(view.downloads.len(), 1);
        assert_eq!(view.downloads[0].track_id, track.id);
        let playback_result = app.play_downloaded_track(&track.id);
        assert!(
            playback_result.is_ok()
                || matches!(
                    playback_result,
                    Err(RuntimeError::Audio(
                        audify_playback::AudioError::NoOutputDevice
                    ))
                )
        );
        assert_eq!(app.playback().queue().entries().len(), 1);
        assert_eq!(app.playback().queue().entries()[0].track.id, track.id);
        assert!(app.remove_download(&track.id).unwrap());
        assert!(!path.exists());
        assert!(app.view_state().unwrap().downloads.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn offline_playback_rejects_missing_cached_audio_without_queue_mutation() {
        let mut app = runtime();
        let track = track("local:one");
        let missing = std::env::temp_dir().join("audify-intentionally-missing-offline-file.mp3");
        let _ = std::fs::remove_file(&missing);
        app.database().save_track(&track).unwrap();
        app.database()
            .save_download(&DownloadRecord {
                track_id: track.id.clone(),
                destination: missing.to_string_lossy().into_owned(),
                state: "completed".into(),
                bytes_downloaded: 12,
                total_bytes: Some(12),
            })
            .unwrap();
        assert!(app.play_downloaded_track(&track.id).is_err());
        assert!(app.view_state().unwrap().queue.is_empty());
    }

    #[test]
    fn download_budget_evicts_oldest_unqueued_files_and_protects_queue_sources() {
        let mut app = runtime();
        let directory =
            std::env::temp_dir().join(format!("audify-budget-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&directory).unwrap();
        let oldest = track("offline:oldest");
        let newer = track("offline:newer");
        let queued = track("offline:queued");
        let oldest_path = directory.join("oldest.m4a");
        let newer_path = directory.join("newer.m4a");
        let queued_path = directory.join("queued.m4a");
        std::fs::write(&oldest_path, [1_u8; 10]).unwrap();
        std::fs::write(&newer_path, [2_u8; 10]).unwrap();
        std::fs::write(&queued_path, [3_u8; 10]).unwrap();
        app.record_completed_download(&oldest, &oldest_path)
            .unwrap();
        app.record_completed_download(&newer, &newer_path).unwrap();
        app.record_completed_download(&queued, &queued_path)
            .unwrap();
        app.database().record_play(&oldest.id, 1_000).unwrap();
        app.database().record_play(&newer.id, 2_000).unwrap();
        app.enqueue_local(&queued.id, &queued_path).unwrap();

        let result = app.evict_downloads_to_budget(20).unwrap();

        assert_eq!(result.bytes_before, 30);
        assert_eq!(result.bytes_after, 20);
        assert_eq!(result.removed_tracks, 1);
        assert!(!oldest_path.exists());
        assert!(newer_path.is_file());
        assert!(queued_path.is_file());
        assert!(app.database().load_download(&oldest.id).unwrap().is_none());
        assert!(app.database().load_download(&newer.id).unwrap().is_some());
        assert!(app.database().load_download(&queued.id).unwrap().is_some());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn queue_manager_moves_and_removes_exact_occurrences() {
        let mut app = runtime();
        let first = track("local:first");
        let duplicate = track("local:duplicate");
        app.database().save_track(&first).unwrap();
        app.database().save_track(&duplicate).unwrap();
        let first_occurrence = app.enqueue_local(&first.id, "first.wav").unwrap();
        let duplicate_one = app
            .enqueue_local(&duplicate.id, "duplicate-one.wav")
            .unwrap();
        let duplicate_two = app
            .enqueue_local(&duplicate.id, "duplicate-two.wav")
            .unwrap();

        assert!(app.move_queue_occurrence(duplicate_two, -1).unwrap());
        assert_eq!(
            app.view_state()
                .unwrap()
                .queue
                .iter()
                .map(|entry| entry.occurrence_id)
                .collect::<Vec<_>>(),
            vec![first_occurrence, duplicate_two, duplicate_one]
        );
        assert!(!app.move_queue_occurrence(first_occurrence, -1).unwrap());
        assert!(app.remove_queue_occurrence(duplicate_two).unwrap());
        assert!(!app.remove_queue_occurrence(duplicate_two).unwrap());
        let state = app.view_state().unwrap();
        assert_eq!(state.queue.len(), 2);
        assert_eq!(state.queue[1].occurrence_id, duplicate_one);
    }
}
