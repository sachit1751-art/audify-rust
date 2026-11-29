mod jiosaavn;
mod lrc_red;
mod lrclib;
mod subsonic;
mod youtube;
mod youtube_cipher;

use std::{
    collections::HashSet,
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use audify_core::{MusicProvider, ProviderError, StreamVariant, Track};
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{BodyExt, Empty};
use hyper::{
    Request, StatusCode,
    header::{ACCEPT, ETAG, IF_RANGE, LAST_MODIFIED, RANGE, USER_AGENT},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde::{Deserialize, Serialize};

pub use jiosaavn::JioSaavnProvider;
pub use lrc_red::LrcRedProvider;
pub use lrclib::LrcLibProvider;
pub use subsonic::{SubsonicConfig, SubsonicProvider};
pub use youtube::{YouTubeAuth, YouTubeMusicProvider};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub configured: bool,
}

/// Result of one independently cancellable item in a bounded download batch.
#[derive(Debug)]
pub struct DownloadOutcome {
    pub track: Track,
    pub result: Result<PathBuf, ProviderError>,
}

/// Matches the original application's four concurrent download workers.
pub const DOWNLOAD_WORKERS: usize = 4;

#[derive(Clone, Default)]
pub struct ProviderManager {
    providers: Vec<Arc<dyn MusicProvider>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct PartialDownloadMetadata {
    track_id: String,
    total_bytes: Option<u64>,
    validator_header: Option<String>,
    validator_value: Option<String>,
}

impl ProviderManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_subsonic(config: SubsonicConfig) -> Result<Self, ProviderError> {
        let mut manager = Self::new();
        manager.register(Arc::new(SubsonicProvider::new(config)?));
        Ok(manager)
    }

    pub fn with_jiosaavn() -> Self {
        let mut manager = Self::new();
        manager.register(Arc::new(JioSaavnProvider::new()));
        manager
    }

    pub fn with_youtube_and_jiosaavn() -> Self {
        let mut manager = Self::with_jiosaavn();
        manager.register(Arc::new(YouTubeMusicProvider::new()));
        manager
    }

    pub fn with_youtube_auth_and_jiosaavn(auth: YouTubeAuth) -> Result<Self, ProviderError> {
        let mut manager = Self::with_jiosaavn();
        manager.register(Arc::new(YouTubeMusicProvider::with_auth(auth)?));
        Ok(manager)
    }

    pub fn register(&mut self, provider: Arc<dyn MusicProvider>) {
        self.providers
            .retain(|existing| existing.provider_id() != provider.provider_id());
        self.providers.push(provider);
        self.providers
            .sort_by(|left, right| left.provider_id().cmp(right.provider_id()));
    }

    pub fn providers(&self) -> Vec<ProviderInfo> {
        self.providers
            .iter()
            .map(|provider| ProviderInfo {
                id: provider.provider_id().to_owned(),
                name: provider.display_name().to_owned(),
                configured: provider.is_configured(),
            })
            .collect()
    }

    pub async fn search(
        &self,
        provider_id: &str,
        query: &str,
    ) -> Result<Vec<Track>, ProviderError> {
        self.provider(provider_id)?.search(query).await
    }

    /// Runs a provider search on a dedicated caller thread. The UI uses this
    /// from its background worker so the Slint event loop is never blocked.
    pub fn search_blocking(
        &self,
        provider_id: &str,
        query: &str,
    ) -> Result<Vec<Track>, ProviderError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        runtime.block_on(self.search(provider_id, query))
    }

    pub fn resolve_stream_blocking(
        &self,
        track: &Track,
    ) -> Result<Vec<StreamVariant>, ProviderError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        runtime.block_on(self.resolve_stream(track))
    }

    /// Resolves and downloads a provider track into a persistent Rust-owned cache file.
    /// The caller can hand the resulting file to the native audio engine.
    pub async fn download_track(
        &self,
        track: &Track,
        cache_directory: impl AsRef<Path>,
    ) -> Result<PathBuf, ProviderError> {
        self.download_track_with_progress(
            track,
            cache_directory,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )
        .await
    }

    pub async fn download_track_with_progress<F>(
        &self,
        track: &Track,
        cache_directory: impl AsRef<Path>,
        cancelled: Arc<AtomicBool>,
        mut progress: F,
    ) -> Result<PathBuf, ProviderError>
    where
        F: FnMut(u64, Option<u64>),
    {
        let variants = self.resolve_stream(track).await?;
        let variant = variants
            .into_iter()
            .max_by_key(|variant| variant.bitrate.unwrap_or(0))
            .ok_or(ProviderError::Unavailable)?;
        let url = url::Url::parse(&variant.url)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        if url.scheme() != "https" {
            return Err(ProviderError::Unsupported);
        }
        let mut name = track
            .id
            .0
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
            name.push_str("track");
        }
        let extension = match variant.mime_type.as_deref() {
            Some("audio/mpeg") => "mp3",
            Some("audio/aac") => "aac",
            Some("audio/mp4a-latm") => "aac",
            Some("audio/mp4") => "m4a",
            Some("audio/webm") => "webm",
            Some("audio/opus") => "opus",
            Some("audio/ogg") => "ogg",
            Some("audio/flac") => "flac",
            _ => "m4a",
        };
        let directory = cache_directory.as_ref();
        tokio::fs::create_dir_all(directory)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        let destination = directory.join(format!("{name}.{extension}"));
        let temporary = directory.join(format!("{name}.{extension}.partial"));
        let metadata_path = directory.join(format!("{name}.{extension}.partial.meta"));
        let mut metadata = tokio::fs::read_to_string(&metadata_path)
            .await
            .ok()
            .and_then(|value| serde_json::from_str::<PartialDownloadMetadata>(&value).ok())
            .filter(|metadata| metadata.track_id == track.id.0);
        let mut offset = tokio::fs::metadata(&temporary)
            .await
            .ok()
            .map_or(0, |metadata| metadata.len());
        offset = resumable_offset(offset, metadata.as_ref(), &track.id.0);
        if offset == 0 {
            offset = 0;
            metadata = None;
            let _ = tokio::fs::remove_file(&temporary).await;
            let _ = tokio::fs::remove_file(&metadata_path).await;
        }

        let connector = HttpsConnectorBuilder::new()
            .with_webpki_roots()
            .https_only()
            .enable_http1()
            .build();
        let client: Client<HttpsConnector<HttpConnector>, Empty<Bytes>> =
            Client::builder(TokioExecutor::new()).build(connector);
        let previous_validator = metadata.as_ref().and_then(|metadata| {
            Some((
                metadata.validator_header.as_deref()?,
                metadata.validator_value.as_deref()?,
            ))
        });
        let mut response = request_download_response(
            &client,
            url.as_str(),
            offset,
            previous_validator,
            &cancelled,
        )
        .await?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(ProviderError::RateLimited {
                retry_after_ms: None,
            });
        }

        let mut expected_total = None;
        if offset > 0 && response.status() == StatusCode::PARTIAL_CONTENT {
            let range = response
                .headers()
                .get(hyper::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_download_content_range);
            let validator = download_validator(&response);
            let validator_matches = metadata.as_ref().is_some_and(|saved| {
                saved.validator_header.as_deref()
                    == validator.as_ref().map(|(name, _)| name.as_str())
                    && saved.validator_value.as_deref()
                        == validator.as_ref().map(|(_, value)| value.as_str())
            });
            if let Some((_start, _end, total)) = range.filter(|(start, _, _)| *start == offset)
                && validator_matches
            {
                expected_total = Some(total);
            } else {
                offset = 0;
                response =
                    request_download_response(&client, url.as_str(), 0, None, &cancelled).await?;
            }
        } else if offset > 0 && response.status() == StatusCode::OK {
            // If-Range failed or the origin ignored Range: this is a fresh full body.
            offset = 0;
        } else if offset > 0 {
            offset = 0;
            response =
                request_download_response(&client, url.as_str(), 0, None, &cancelled).await?;
        }
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(ProviderError::RateLimited {
                retry_after_ms: None,
            });
        }
        if !response.status().is_success() {
            return Err(ProviderError::HttpStatus(response.status().as_u16()));
        }
        if response.status() == StatusCode::PARTIAL_CONTENT && expected_total.is_none() {
            let (start, _end, total) = response
                .headers()
                .get(hyper::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_download_content_range)
                .ok_or_else(|| {
                    ProviderError::InvalidResponse("invalid download Content-Range".into())
                })?;
            if start != 0 {
                return Err(ProviderError::InvalidResponse(
                    "download range did not start at byte zero".into(),
                ));
            }
            expected_total = Some(total);
        } else if expected_total.is_none() {
            expected_total = response
                .headers()
                .get(hyper::header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .map(|length| length.saturating_add(offset));
        }
        let validator = download_validator(&response);
        let partial_metadata = PartialDownloadMetadata {
            track_id: track.id.0.clone(),
            total_bytes: expected_total,
            validator_header: validator.as_ref().map(|(name, _)| name.clone()),
            validator_value: validator.map(|(_, value)| value),
        };
        if cancelled.load(Ordering::Acquire) {
            return Err(ProviderError::Cancelled);
        }
        tokio::fs::write(
            &metadata_path,
            serde_json::to_vec(&partial_metadata)
                .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?,
        )
        .await
        .map_err(|error| ProviderError::Network(error.to_string()))?;

        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(offset > 0)
            .truncate(offset == 0)
            .open(&temporary)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        let mut body = response.into_body().into_data_stream();
        let mut total = offset;
        let mut last_progress = offset;
        progress(total, expected_total);
        loop {
            let next_chunk = tokio::select! {
                chunk = body.next() => chunk,
                _ = wait_for_download_cancel(&cancelled) => {
                    tokio::io::AsyncWriteExt::flush(&mut file)
                        .await
                        .map_err(|error| ProviderError::Network(error.to_string()))?;
                    return Err(ProviderError::Cancelled);
                }
            };
            let Some(chunk) = next_chunk else {
                break;
            };
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => return Err(ProviderError::Network(error.to_string())),
            };
            total = total.saturating_add(chunk.len() as u64);
            if total > 512 * 1024 * 1024 {
                drop(file);
                let _ = tokio::fs::remove_file(&temporary).await;
                let _ = tokio::fs::remove_file(&metadata_path).await;
                return Err(ProviderError::InvalidResponse(
                    "provider stream exceeds 512 MiB safety limit".into(),
                ));
            }
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
                .await
                .map_err(|error| ProviderError::Network(error.to_string()))?;
            tokio::io::AsyncWriteExt::flush(&mut file)
                .await
                .map_err(|error| ProviderError::Network(error.to_string()))?;
            if total.saturating_sub(last_progress) >= 256 * 1024 {
                progress(total, expected_total);
                last_progress = total;
            }
        }
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        drop(file);
        progress(total, expected_total);
        if total == 0 {
            let _ = tokio::fs::remove_file(&temporary).await;
            let _ = tokio::fs::remove_file(&metadata_path).await;
            return Err(ProviderError::InvalidResponse(
                "provider returned an empty audio stream".into(),
            ));
        }
        if expected_total.is_some_and(|expected| expected != total) {
            return Err(ProviderError::InvalidResponse(format!(
                "download is incomplete ({total} of {} bytes); retry to resume",
                expected_total.unwrap_or_default()
            )));
        }
        if destination.exists() {
            tokio::fs::remove_file(&destination)
                .await
                .map_err(|error| ProviderError::Network(error.to_string()))?;
        }
        tokio::fs::rename(&temporary, &destination)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        let _ = tokio::fs::remove_file(&metadata_path).await;
        Ok(destination)
    }

    /// Downloads a batch with four concurrent workers. Each track has its own
    /// cancellation token, duplicate provider-qualified IDs are collapsed
    /// before any network request, and completion results retain their track
    /// identity even when workers finish out of order.
    pub async fn download_tracks_with_progress<F>(
        &self,
        requests: Vec<(Track, Arc<AtomicBool>)>,
        cache_directory: impl AsRef<Path>,
        progress: F,
    ) -> Vec<DownloadOutcome>
    where
        F: Fn(&Track, u64, Option<u64>) + Send + Sync + 'static,
    {
        let requests = deduplicate_download_requests(requests);
        let cache_directory = cache_directory.as_ref().to_path_buf();
        let progress = Arc::new(progress);
        let tasks = requests.into_iter().map(|(track, cancelled)| {
            let directory = cache_directory.clone();
            let progress = Arc::clone(&progress);
            async move {
                let result = self
                    .download_track_with_progress(&track, directory, cancelled, |bytes, total| {
                        progress(&track, bytes, total);
                    })
                    .await;
                DownloadOutcome { track, result }
            }
        });
        run_download_workers(tasks).await
    }

    /// Blocking adapter for UI/platform worker threads. It never runs on the
    /// Slint event loop and preserves the same per-track cancellation contract.
    pub fn download_tracks_blocking_with_progress<F>(
        &self,
        requests: Vec<(Track, Arc<AtomicBool>)>,
        cache_directory: impl AsRef<Path>,
        progress: F,
    ) -> Result<Vec<DownloadOutcome>, ProviderError>
    where
        F: Fn(&Track, u64, Option<u64>) + Send + Sync + 'static,
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        Ok(runtime.block_on(self.download_tracks_with_progress(
            requests,
            cache_directory,
            progress,
        )))
    }

    pub fn download_track_blocking(
        &self,
        track: &Track,
        cache_directory: impl AsRef<Path>,
    ) -> Result<PathBuf, ProviderError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        runtime.block_on(self.download_track(track, cache_directory))
    }

    pub fn download_track_blocking_with_progress<F>(
        &self,
        track: &Track,
        cache_directory: impl AsRef<Path>,
        cancelled: Arc<AtomicBool>,
        progress: F,
    ) -> Result<PathBuf, ProviderError>
    where
        F: FnMut(u64, Option<u64>),
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        runtime.block_on(self.download_track_with_progress(
            track,
            cache_directory,
            cancelled,
            progress,
        ))
    }

    pub async fn search_all(
        &self,
        query: &str,
    ) -> Vec<(String, Result<Vec<Track>, ProviderError>)> {
        let mut results = Vec::with_capacity(self.providers.len());
        for provider in &self.providers {
            results.push((
                provider.provider_id().to_owned(),
                provider.search(query).await,
            ));
        }
        results
    }

    pub async fn resolve_stream(&self, track: &Track) -> Result<Vec<StreamVariant>, ProviderError> {
        let provider_id = track
            .id
            .0
            .split_once(':')
            .map(|(provider, _)| provider)
            .ok_or(ProviderError::InvalidResponse(
                "track ID has no provider prefix".into(),
            ))?;
        self.provider(provider_id)?.resolve_stream(track).await
    }

    pub async fn resolve_artwork(&self, track: &Track) -> Result<Option<String>, ProviderError> {
        let provider_id = track
            .id
            .0
            .split_once(':')
            .map(|(provider, _)| provider)
            .ok_or(ProviderError::InvalidResponse(
                "track ID has no provider prefix".into(),
            ))?;
        self.provider(provider_id)?.resolve_artwork(track).await
    }

    fn provider(&self, id: &str) -> Result<&Arc<dyn MusicProvider>, ProviderError> {
        self.providers
            .iter()
            .find(|provider| provider.provider_id() == id)
            .ok_or(ProviderError::Unavailable)
    }
}

fn deduplicate_download_requests(
    requests: Vec<(Track, Arc<AtomicBool>)>,
) -> Vec<(Track, Arc<AtomicBool>)> {
    let mut seen = HashSet::new();
    requests
        .into_iter()
        .filter(|(track, _)| seen.insert(track.id.0.clone()))
        .collect()
}

async fn run_download_workers<T, F>(tasks: impl IntoIterator<Item = F>) -> Vec<T>
where
    F: Future<Output = T>,
{
    futures_util::stream::iter(tasks)
        .buffer_unordered(DOWNLOAD_WORKERS)
        .collect()
        .await
}

async fn request_download_response(
    client: &Client<HttpsConnector<HttpConnector>, Empty<Bytes>>,
    url: &str,
    offset: u64,
    validator: Option<(&str, &str)>,
    cancelled: &AtomicBool,
) -> Result<hyper::Response<hyper::body::Incoming>, ProviderError> {
    let mut request = Request::get(url)
        .header(ACCEPT, "audio/*,application/octet-stream;q=0.9,*/*;q=0.8")
        .header(USER_AGENT, "Audify-Rust/0.1");
    if offset > 0 {
        request = request.header(RANGE, format!("bytes={offset}-"));
    }
    if let Some((header, value)) = validator
        && (header == "etag" || header == "last-modified")
    {
        request = request.header(IF_RANGE, value);
    }
    let request = request
        .body(Empty::<Bytes>::new())
        .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
    tokio::select! {
        response = client.request(request) => response.map_err(|error| ProviderError::Network(error.to_string())),
        _ = wait_for_download_cancel(cancelled) => Err(ProviderError::Cancelled),
    }
}

async fn wait_for_download_cancel(cancelled: &AtomicBool) {
    while !cancelled.load(Ordering::Acquire) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

fn download_validator<B>(response: &hyper::Response<B>) -> Option<(String, String)> {
    response
        .headers()
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.starts_with("W/"))
        .map(|value| ("etag".into(), value.into()))
        .or_else(|| {
            response
                .headers()
                .get(LAST_MODIFIED)
                .and_then(|value| value.to_str().ok())
                .map(|value| ("last-modified".into(), value.into()))
        })
}

fn parse_download_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn resumable_offset(
    existing_bytes: u64,
    metadata: Option<&PartialDownloadMetadata>,
    track_id: &str,
) -> u64 {
    if existing_bytes > 0
        && metadata.is_some_and(|metadata| {
            metadata.track_id == track_id && metadata.validator_value.is_some()
        })
    {
        existing_bytes
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audify_core::TrackId;

    fn sample_track(id: &str) -> Track {
        Track {
            id: TrackId(id.into()),
            title: id.into(),
            artist: "Artist".into(),
            album: None,
            duration_ms: None,
            artwork_url: None,
        }
    }

    #[test]
    fn download_batch_deduplicates_track_ids_before_network_work() {
        let first = sample_track("youtube:one");
        let duplicate = sample_track("youtube:one");
        let other_provider = sample_track("jiosaavn:one");
        let first_cancel = Arc::new(AtomicBool::new(false));
        let duplicate_cancel = Arc::new(AtomicBool::new(false));
        let other_cancel = Arc::new(AtomicBool::new(false));
        let requests = deduplicate_download_requests(vec![
            (first.clone(), Arc::clone(&first_cancel)),
            (duplicate, duplicate_cancel),
            (other_provider.clone(), Arc::clone(&other_cancel)),
        ]);
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].0, first);
        assert_eq!(requests[1].0, other_provider);
        assert!(Arc::ptr_eq(&requests[0].1, &first_cancel));
        assert!(Arc::ptr_eq(&requests[1].1, &other_cancel));
    }

    #[tokio::test]
    async fn download_batch_never_exceeds_four_concurrent_workers() {
        use std::sync::atomic::AtomicUsize;
        use std::time::Duration;

        let active = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let tasks = (0..13).map(|_| {
            let active = Arc::clone(&active);
            let maximum = Arc::clone(&maximum);
            async move {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                maximum.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(2)).await;
                active.fetch_sub(1, Ordering::SeqCst);
            }
        });
        run_download_workers(tasks).await;
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(maximum.load(Ordering::SeqCst), DOWNLOAD_WORKERS);
    }

    #[test]
    fn download_resume_requires_matching_track_and_strong_validator() {
        let metadata = PartialDownloadMetadata {
            track_id: "jiosaavn:one".into(),
            total_bytes: Some(100),
            validator_header: Some("etag".into()),
            validator_value: Some("\"stable\"".into()),
        };
        assert_eq!(resumable_offset(40, Some(&metadata), "jiosaavn:one"), 40);
        assert_eq!(resumable_offset(40, Some(&metadata), "jiosaavn:two"), 0);
        let no_validator = PartialDownloadMetadata {
            validator_value: None,
            ..metadata.clone()
        };
        assert_eq!(resumable_offset(40, Some(&no_validator), "jiosaavn:one"), 0);
        assert_eq!(resumable_offset(0, Some(&metadata), "jiosaavn:one"), 0);
    }

    #[test]
    fn parses_download_content_range_without_accepting_unknown_total() {
        assert_eq!(
            parse_download_content_range("bytes 50-99/100"),
            Some((50, 99, 100))
        );
        assert_eq!(parse_download_content_range("bytes 50-99/*"), None);
        assert_eq!(parse_download_content_range("bytes */100"), None);
    }

    #[test]
    fn download_validator_prefers_strong_etag_then_last_modified() {
        let strong = hyper::Response::builder()
            .header(ETAG, "\"strong\"")
            .body(Empty::<Bytes>::new())
            .unwrap();
        assert_eq!(
            download_validator(&strong),
            Some(("etag".into(), "\"strong\"".into()))
        );
        let weak = hyper::Response::builder()
            .header(ETAG, "W/\"weak\"")
            .header(LAST_MODIFIED, "Sun, 29 Nov 2026 08:00:00 GMT")
            .body(Empty::<Bytes>::new())
            .unwrap();
        assert_eq!(
            download_validator(&weak),
            Some((
                "last-modified".into(),
                "Sun, 29 Nov 2026 08:00:00 GMT".into()
            ))
        );
    }

    #[test]
    fn manager_reports_registered_subsonic_provider_without_exposing_credentials() {
        let config = SubsonicConfig::new("https://music.example.invalid", "user", "secret");
        let manager = ProviderManager::with_subsonic(config).unwrap();
        assert_eq!(
            manager.providers(),
            vec![ProviderInfo {
                id: "subsonic".into(),
                name: "Subsonic".into(),
                configured: true,
            }]
        );
    }

    #[test]
    fn manager_replaces_duplicate_provider_ids() {
        let first =
            SubsonicProvider::new(SubsonicConfig::new("https://one.invalid", "u", "p")).unwrap();
        let second =
            SubsonicProvider::new(SubsonicConfig::new("https://two.invalid", "u", "p")).unwrap();
        let mut manager = ProviderManager::new();
        manager.register(Arc::new(first));
        manager.register(Arc::new(second));
        assert_eq!(manager.providers().len(), 1);
    }

    #[test]
    fn unknown_provider_returns_unavailable_without_network_access() {
        let manager = ProviderManager::new();
        let track = Track {
            id: TrackId("missing:123".into()),
            title: "Track".into(),
            artist: "Artist".into(),
            album: None,
            duration_ms: None,
            artwork_url: None,
        };
        assert!(matches!(
            manager.provider("missing"),
            Err(ProviderError::Unavailable)
        ));
        assert!(track.id.0.starts_with("missing:"));
    }

    #[test]
    fn authenticated_youtube_manager_registers_provider_without_exposing_cookie() {
        let manager = ProviderManager::with_youtube_auth_and_jiosaavn(YouTubeAuth::new(
            "SAPISID=do-not-display-this-secret",
        ))
        .unwrap();
        let providers = manager.providers();
        assert!(
            providers
                .iter()
                .any(|provider| provider.id == "youtube" && provider.configured)
        );
        assert!(providers.iter().any(|provider| provider.id == "jiosaavn"));
        let rendered = format!("{providers:?}");
        assert!(!rendered.contains("do-not-display-this-secret"));
    }
}
