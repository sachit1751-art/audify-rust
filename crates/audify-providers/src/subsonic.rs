use audify_core::{MusicProvider, ProviderError, StreamVariant, Track, TrackId};
use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::{Method, Request, StatusCode, header::USER_AGENT};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use md5::{Digest, Md5};
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;
use uuid::Uuid;

const API_VERSION: &str = "1.16.1";
type SubsonicHttpClient = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

/// Credentials are held in memory only. The application must load them from its protected
/// credential store; this type intentionally does not implement `Debug` or `Serialize`.
pub struct SubsonicConfig {
    pub base_url: String,
    pub username: String,
    password: String,
    pub client_name: String,
}

impl SubsonicConfig {
    pub fn new(
        base_url: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            username: username.into(),
            password: password.into(),
            client_name: "Audify".into(),
        }
    }
}

pub struct SubsonicProvider {
    base_url: Url,
    username: String,
    password: String,
    client_name: String,
    client: SubsonicHttpClient,
}

impl SubsonicProvider {
    pub fn new(config: SubsonicConfig) -> Result<Self, ProviderError> {
        if config.username.trim().is_empty() || config.password.is_empty() {
            return Err(ProviderError::InvalidCredentials);
        }
        let base_url = Url::parse(config.base_url.trim())
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        if !matches!(base_url.scheme(), "https" | "http") || base_url.host_str().is_none() {
            return Err(ProviderError::InvalidResponse(
                "Subsonic server must use an HTTP(S) URL".into(),
            ));
        }
        let connector = HttpsConnectorBuilder::new()
            .with_webpki_roots()
            .https_or_http()
            .enable_http1()
            .build();
        let client = Client::builder(TokioExecutor::new()).build(connector);
        Ok(Self {
            base_url,
            username: config.username,
            password: config.password,
            client_name: config.client_name,
            client,
        })
    }

    fn endpoint(&self, method: &str) -> Result<Url, ProviderError> {
        let mut url = self.base_url.clone();
        let path = format!("{}/rest/{method}.view", url.path().trim_end_matches('/'));
        url.set_path(&path);
        url.set_query(None);
        Ok(url)
    }

    fn add_auth(&self, url: &mut Url) {
        let salt = Uuid::new_v4().simple().to_string();
        let mut digest = Md5::new();
        digest.update(self.password.as_bytes());
        digest.update(salt.as_bytes());
        let token = format!("{:x}", digest.finalize());
        url.query_pairs_mut()
            .append_pair("u", &self.username)
            .append_pair("t", &token)
            .append_pair("s", &salt)
            .append_pair("v", API_VERSION)
            .append_pair("c", &self.client_name)
            .append_pair("f", "json");
    }

    fn remote_id<'a>(&self, track: &'a Track) -> Result<&'a str, ProviderError> {
        track
            .id
            .0
            .strip_prefix("subsonic:")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                ProviderError::InvalidResponse("track does not belong to Subsonic".into())
            })
    }

    fn artwork_marker(cover_art_id: &str) -> String {
        format!("subsonic-cover:{cover_art_id}")
    }

    fn map_song(&self, song: SubsonicSong) -> Track {
        let artwork_url = song.cover_art.as_deref().map(Self::artwork_marker);
        Track {
            id: TrackId(format!("subsonic:{}", song.id)),
            title: song.title,
            artist: song.artist.unwrap_or_default(),
            album: song.album,
            duration_ms: song.duration.map(|seconds| seconds.saturating_mul(1000)),
            artwork_url,
        }
    }

    async fn get_json<T: DeserializeOwned>(&self, url: Url) -> Result<T, ProviderError> {
        let request = Request::builder()
            .method(Method::GET)
            .uri(url.as_str())
            .header(USER_AGENT, "Audify-Rust/1.0")
            .body(Empty::<Bytes>::new())
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        let response = self
            .client
            .request(request)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ProviderError::RateLimited {
                retry_after_ms: None,
            });
        }
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ProviderError::AuthenticationRequired);
        }
        if !status.is_success() {
            return Err(ProviderError::HttpStatus(status.as_u16()));
        }
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?
            .to_bytes();
        serde_json::from_slice::<T>(&body)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))
    }

    fn check_api_status(status: &str, error: Option<ApiError>) -> Result<(), ProviderError> {
        if status.eq_ignore_ascii_case("ok") {
            return Ok(());
        }
        if let Some(error) = error {
            return match error.code {
                40 | 41 => Err(ProviderError::AuthenticationRequired),
                70 => Err(ProviderError::Unavailable),
                _ => Err(ProviderError::InvalidResponse(error.message)),
            };
        }
        Err(ProviderError::InvalidResponse(
            "Subsonic API returned a failed status".into(),
        ))
    }
}

#[async_trait::async_trait]
impl MusicProvider for SubsonicProvider {
    fn provider_id(&self) -> &'static str {
        "subsonic"
    }
    fn display_name(&self) -> &'static str {
        "Subsonic"
    }
    fn is_configured(&self) -> bool {
        !self.username.is_empty() && !self.password.is_empty()
    }

    async fn search(&self, query: &str) -> Result<Vec<Track>, ProviderError> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut url = self.endpoint("search3")?;
        self.add_auth(&mut url);
        url.query_pairs_mut()
            .append_pair("query", query.trim())
            .append_pair("songCount", "50")
            .append_pair("albumCount", "0")
            .append_pair("artistCount", "0");
        let envelope: SearchEnvelope = self.get_json(url).await?;
        Self::check_api_status(&envelope.response.status, envelope.response.error)?;
        Ok(envelope
            .response
            .search_result
            .unwrap_or_default()
            .song
            .into_iter()
            .map(|song| self.map_song(song))
            .collect())
    }

    async fn resolve_stream(&self, track: &Track) -> Result<Vec<StreamVariant>, ProviderError> {
        let remote_id = self.remote_id(track)?;
        let mut url = self.endpoint("stream")?;
        self.add_auth(&mut url);
        url.query_pairs_mut().append_pair("id", remote_id);
        Ok(vec![StreamVariant {
            url: url.into(),
            mime_type: None,
            bitrate: None,
            expires_at_epoch_ms: None,
        }])
    }

    async fn resolve_artwork(&self, track: &Track) -> Result<Option<String>, ProviderError> {
        let Some(marker) = track.artwork_url.as_deref() else {
            return Ok(None);
        };
        let Some(cover_art_id) = marker.strip_prefix("subsonic-cover:") else {
            return Ok(None);
        };
        if cover_art_id.is_empty() {
            return Ok(None);
        }
        let mut url = self.endpoint("getCoverArt")?;
        self.add_auth(&mut url);
        url.query_pairs_mut()
            .append_pair("id", cover_art_id)
            .append_pair("size", "512");
        Ok(Some(url.into()))
    }
}

#[derive(Deserialize)]
struct SearchEnvelope {
    #[serde(rename = "subsonic-response")]
    response: SearchResponse,
}

#[derive(Deserialize)]
struct SearchResponse {
    status: String,
    #[serde(rename = "searchResult3")]
    search_result: Option<SearchResult>,
    error: Option<ApiError>,
}

#[derive(Default, Deserialize)]
struct SearchResult {
    #[serde(default)]
    song: Vec<SubsonicSong>,
}

#[derive(Deserialize)]
struct SubsonicSong {
    id: String,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    duration: Option<u64>,
    #[serde(rename = "coverArt")]
    cover_art: Option<String>,
}

#[derive(Deserialize)]
struct ApiError {
    code: u16,
    message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_maps_subsonic_song_metadata_without_persisting_signed_artwork_urls() {
        let provider = SubsonicProvider::new(SubsonicConfig::new(
            "https://music.example.invalid/subsonic",
            "user",
            "secret",
        ))
        .unwrap();
        let track = provider.map_song(SubsonicSong {
            id: "song-42".into(),
            title: "Night Drive".into(),
            artist: Some("Example Artist".into()),
            album: Some("After Dark".into()),
            duration: Some(215),
            cover_art: Some("cover-7".into()),
        });
        assert_eq!(track.id.0, "subsonic:song-42");
        assert_eq!(track.duration_ms, Some(215_000));
        assert_eq!(track.artwork_url.as_deref(), Some("subsonic-cover:cover-7"));
    }

    #[test]
    fn stream_url_keeps_server_context_path_and_uses_token_auth() {
        let provider = SubsonicProvider::new(SubsonicConfig::new(
            "https://music.example.invalid/subsonic",
            "user",
            "secret",
        ))
        .unwrap();
        let mut url = provider.endpoint("stream").unwrap();
        provider.add_auth(&mut url);
        url.query_pairs_mut().append_pair("id", "song-42");
        assert_eq!(url.path(), "/subsonic/rest/stream.view");
        let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(query.get("u").map(String::as_str), Some("user"));
        assert_eq!(query.get("id").map(String::as_str), Some("song-42"));
        assert!(query.contains_key("t"));
        assert!(query.contains_key("s"));
    }

    #[test]
    fn rejects_empty_credentials_and_non_http_schemes() {
        assert!(matches!(
            SubsonicProvider::new(SubsonicConfig::new("https://music.example", "", "p")),
            Err(ProviderError::InvalidCredentials)
        ));
        assert!(SubsonicProvider::new(SubsonicConfig::new("file:///music", "u", "p")).is_err());
    }

    #[test]
    fn subsonic_api_errors_require_authentication_for_invalid_sessions() {
        assert!(matches!(
            SubsonicProvider::check_api_status(
                "failed",
                Some(ApiError {
                    code: 40,
                    message: "Invalid credentials".into()
                })
            ),
            Err(ProviderError::AuthenticationRequired)
        ));
        assert!(matches!(
            SubsonicProvider::check_api_status("ok", None),
            Ok(())
        ));
    }
}
