mod jiosaavn;
mod lrc_red;
mod lrclib;
mod subsonic;
mod youtube;
mod youtube_cipher;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use audify_core::{MusicProvider, ProviderError, StreamVariant, Track};
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{BodyExt, Empty};
use hyper::{
    Request, StatusCode,
    header::{ACCEPT, USER_AGENT},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};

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

#[derive(Clone, Default)]
pub struct ProviderManager {
    providers: Vec<Arc<dyn MusicProvider>>,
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
        let connector = HttpsConnectorBuilder::new()
            .with_webpki_roots()
            .https_only()
            .enable_http1()
            .build();
        let client: Client<HttpsConnector<HttpConnector>, Empty<Bytes>> =
            Client::builder(TokioExecutor::new()).build(connector);
        let request = Request::get(url.as_str())
            .header(ACCEPT, "audio/*,application/octet-stream;q=0.9,*/*;q=0.8")
            .header(USER_AGENT, "Audify-Rust/0.1")
            .body(Empty::<Bytes>::new())
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        let response = client
            .request(request)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(ProviderError::RateLimited {
                retry_after_ms: None,
            });
        }
        if !response.status().is_success() {
            return Err(ProviderError::HttpStatus(response.status().as_u16()));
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
        let mut file = tokio::fs::File::create(&temporary)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        let mut body = response.into_body().into_data_stream();
        let mut total = 0_u64;
        while let Some(chunk) = body.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&temporary).await;
                    return Err(ProviderError::Network(error.to_string()));
                }
            };
            total = total.saturating_add(chunk.len() as u64);
            if total > 512 * 1024 * 1024 {
                drop(file);
                let _ = tokio::fs::remove_file(&temporary).await;
                return Err(ProviderError::InvalidResponse(
                    "provider stream exceeds 512 MiB safety limit".into(),
                ));
            }
            if let Err(error) = tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await {
                drop(file);
                let _ = tokio::fs::remove_file(&temporary).await;
                return Err(ProviderError::Network(error.to_string()));
            }
        }
        if let Err(error) = tokio::io::AsyncWriteExt::flush(&mut file).await {
            drop(file);
            let _ = tokio::fs::remove_file(&temporary).await;
            return Err(ProviderError::Network(error.to_string()));
        }
        drop(file);
        if total == 0 {
            let _ = tokio::fs::remove_file(&temporary).await;
            return Err(ProviderError::InvalidResponse(
                "provider returned an empty audio stream".into(),
            ));
        }
        if destination.exists() {
            tokio::fs::remove_file(&destination)
                .await
                .map_err(|error| ProviderError::Network(error.to_string()))?;
        }
        tokio::fs::rename(&temporary, &destination)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        Ok(destination)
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

#[cfg(test)]
mod tests {
    use super::*;
    use audify_core::TrackId;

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
