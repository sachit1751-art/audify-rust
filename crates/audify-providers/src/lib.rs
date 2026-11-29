mod jiosaavn;
mod subsonic;

use std::sync::Arc;

use audify_core::{MusicProvider, ProviderError, StreamVariant, Track};

pub use jiosaavn::JioSaavnProvider;
pub use subsonic::{SubsonicConfig, SubsonicProvider};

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
}
