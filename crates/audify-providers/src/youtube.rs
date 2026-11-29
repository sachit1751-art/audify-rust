use audify_core::{LyricLine, MusicProvider, ProviderError, StreamVariant, Track, TrackId};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, StatusCode,
    header::{ACCEPT, CONTENT_TYPE, USER_AGENT},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde_json::{Value, json};
use std::sync::RwLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

use crate::youtube_cipher::PlayerJsCipher;

const API_BASE: &str = "https://music.youtube.com/youtubei/v1";
const CLIENT_VERSION: &str = "1.20260707.12.00";
const CLIENT_NAME: &str = "67";
const USER_AGENT_VALUE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";

type YouTubeHttpClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// YouTube Music catalogue and player adapter. Authentication is injected by
/// the platform login bridge and held in memory only; cookie values are never
/// persisted or included in provider diagnostics.
pub struct YouTubeMusicProvider {
    client: YouTubeHttpClient,
    auth: RwLock<Option<YouTubeAuth>>,
    player_script: RwLock<Option<(Instant, String)>>,
}

/// Session material supplied by a platform-owned Google sign-in surface.
/// The caller is responsible for obtaining the cookie with user consent.
#[derive(Clone)]
pub struct YouTubeAuth {
    pub cookie: String,
    pub auth_user: String,
    pub page_id: Option<String>,
    pub visitor_data: Option<String>,
}

impl YouTubeAuth {
    /// Creates a session from the cookie string supplied by the platform's
    /// authenticated YouTube Music WebView. The live shell replaces account
    /// index `0` with its actual `SESSION_INDEX` before provider requests.
    pub fn new(cookie: impl Into<String>) -> Self {
        Self {
            cookie: cookie.into(),
            auth_user: "0".into(),
            page_id: None,
            visitor_data: None,
        }
    }
}

impl Default for YouTubeMusicProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl YouTubeMusicProvider {
    pub fn new() -> Self {
        let connector = HttpsConnectorBuilder::new()
            .with_webpki_roots()
            .https_only()
            .enable_http1()
            .build();
        Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            auth: RwLock::new(None),
            player_script: RwLock::new(None),
        }
    }

    pub fn with_auth(auth: YouTubeAuth) -> Result<Self, ProviderError> {
        validate_auth(&auth)?;
        let provider = Self::new();
        *provider
            .auth
            .write()
            .map_err(|_| ProviderError::Unavailable)? = Some(auth);
        Ok(provider)
    }

    async fn ensure_session_context(&self) -> Result<(), ProviderError> {
        let current = self
            .auth
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .clone()
            .ok_or(ProviderError::AuthenticationRequired)?;
        if current.visitor_data.is_some() {
            return Ok(());
        }
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri("https://music.youtube.com/")
            .header(USER_AGENT, USER_AGENT_VALUE)
            .header("Cookie", &current.cookie);
        if let Some(sapisid) = sapisid_from_cookie(&current.cookie) {
            builder = builder.header(
                "Authorization",
                sapisid_hash(&sapisid, "https://music.youtube.com"),
            );
        }
        let request = builder
            .body(Full::new(Bytes::new()))
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        let response = self
            .client
            .request(request)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        if !response.status().is_success() {
            return Err(
                if matches!(
                    response.status(),
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                ) {
                    ProviderError::AuthenticationRequired
                } else {
                    ProviderError::HttpStatus(response.status().as_u16())
                },
            );
        }
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?
            .to_bytes();
        if body.len() > 5 * 1024 * 1024 {
            return Err(ProviderError::InvalidResponse(
                "YouTube session shell exceeds 5 MiB".into(),
            ));
        }
        let html = std::str::from_utf8(&body)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        if extract_config_value(html, "LOGGED_IN").as_deref() != Some("true") {
            return Err(ProviderError::AuthenticationRequired);
        }
        let visitor_data = extract_config_value(html, "VISITOR_DATA")
            .filter(|value| !value.is_empty())
            .ok_or(ProviderError::Unavailable)?;
        let mut updated = current;
        updated.visitor_data = Some(visitor_data);
        if let Some(index) = extract_config_value(html, "SESSION_INDEX")
            && index.len() <= 2
            && index.bytes().all(|byte| byte.is_ascii_digit())
        {
            updated.auth_user = index;
        }
        updated.page_id =
            extract_config_value(html, "DELEGATED_SESSION_ID").filter(|value| !value.is_empty());
        *self.auth.write().map_err(|_| ProviderError::Unavailable)? = Some(updated);
        Ok(())
    }

    fn context() -> Value {
        json!({"client": {
            "clientName": "WEB_REMIX",
            "clientVersion": CLIENT_VERSION,
            "hl": "en"
        }, "user": {"lockedSafetyMode": false}, "request": {"useSsl": true}})
    }

    async fn post(&self, endpoint: &str, body: Value) -> Result<Value, ProviderError> {
        self.post_with_client(endpoint, body, "WEB_REMIX", CLIENT_VERSION, CLIENT_NAME)
            .await
    }

    async fn post_with_client(
        &self,
        endpoint: &str,
        body: Value,
        client_name: &str,
        client_version: &str,
        client_id: &str,
    ) -> Result<Value, ProviderError> {
        let mut body = body;
        body["context"]["client"]["clientName"] = json!(client_name);
        body["context"]["client"]["clientVersion"] = json!(client_version);
        let auth = self
            .auth
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .clone();
        if let Some(visitor_data) = auth.as_ref().and_then(|auth| auth.visitor_data.as_deref()) {
            body["context"]["client"]["visitorData"] = json!(visitor_data);
        }
        let user_agent = match client_name {
            "ANDROID_MUSIC" => format!(
                "com.google.android.apps.youtube.music/{client_version} (Linux; U; Android 15; en_US; Pixel 9 Pro; Build/AP4A.250205.002) gzip"
            ),
            "IOS" => format!(
                "com.google.ios.youtube/{client_version} (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
            ),
            _ => USER_AGENT_VALUE.to_owned(),
        };
        if client_name == "ANDROID_MUSIC" || client_name == "IOS" {
            body["context"]["client"]["userAgent"] = json!(user_agent);
        }
        let mut url = Url::parse(&format!("{API_BASE}/{endpoint}"))
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        url.query_pairs_mut()
            .append_pair("prettyPrint", "false")
            .append_pair("hl", "en");
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, user_agent)
            .header("X-YouTube-Client-Name", client_id)
            .header("X-YouTube-Client-Version", client_version);
        if matches!(client_name, "WEB_REMIX" | "WEB" | "MWEB") {
            let origin = if client_name == "WEB" || client_name == "MWEB" {
                "https://www.youtube.com"
            } else {
                "https://music.youtube.com"
            };
            builder = builder
                .header("Origin", origin)
                .header("Referer", format!("{origin}/"))
                .header("X-Origin", origin);
        }
        if let Some(auth) = &auth {
            let origin = if client_name == "WEB" {
                "https://www.youtube.com"
            } else {
                "https://music.youtube.com"
            };
            if let Some(sapisid) = sapisid_from_cookie(&auth.cookie) {
                builder = builder.header("Authorization", sapisid_hash(&sapisid, origin));
            }
            builder = builder
                .header("Cookie", &auth.cookie)
                .header("X-Goog-AuthUser", &auth.auth_user)
                .header("X-Origin", origin);
            if let Some(page_id) = auth.page_id.as_deref() {
                builder = builder.header("X-Goog-PageId", page_id);
            }
        }
        let request = builder
            .body(Full::new(Bytes::from(body.to_string())))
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
        if !status.is_success() {
            return Err(ProviderError::HttpStatus(status.as_u16()));
        }
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?
            .to_bytes();
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(ProviderError::InvalidResponse(
                "YouTube response exceeds 16 MiB".into(),
            ));
        }
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        Ok(value)
    }

    async fn fetch_player_script(&self, video_id: &str) -> Result<String, ProviderError> {
        if let Some((fetched_at, script)) = self
            .player_script
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .as_ref()
            && fetched_at.elapsed() < Duration::from_secs(30 * 60)
        {
            return Ok(script.clone());
        }
        let url = format!("https://www.youtube.com/watch?v={video_id}&hl=en");
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri(url)
            .header(USER_AGENT, USER_AGENT_VALUE)
            .header(ACCEPT, "text/html,application/xhtml+xml");
        if let Some(auth) = self
            .auth
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .clone()
        {
            builder = builder.header("Cookie", auth.cookie);
        }
        let request = builder
            .body(Full::new(Bytes::new()))
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        let response = self
            .client
            .request(request)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        if !response.status().is_success() {
            return Err(ProviderError::HttpStatus(response.status().as_u16()));
        }
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?
            .to_bytes();
        if bytes.len() > 12 * 1024 * 1024 {
            return Err(ProviderError::InvalidResponse(
                "YouTube watch page exceeds 12 MiB".into(),
            ));
        }
        let html = std::str::from_utf8(&bytes)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        let script_path = extract_config_value(html, "PLAYER_JS_URL")
            .or_else(|| extract_config_value(html, "jsUrl"))
            .ok_or(ProviderError::Unavailable)?;
        let script_url = if script_path.starts_with("https://") {
            Url::parse(&script_path)
                .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?
        } else {
            Url::parse(&format!(
                "https://www.youtube.com{}",
                if script_path.starts_with('/') {
                    script_path
                } else {
                    format!("/{script_path}")
                }
            ))
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?
        };
        if script_url.host_str() != Some("www.youtube.com") || script_url.scheme() != "https" {
            return Err(ProviderError::InvalidResponse(
                "unexpected YouTube player script host".into(),
            ));
        }
        let request = Request::builder()
            .method(Method::GET)
            .uri(script_url.as_str())
            .header(USER_AGENT, USER_AGENT_VALUE)
            .body(Full::new(Bytes::new()))
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        let response = self
            .client
            .request(request)
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        if !response.status().is_success() {
            return Err(ProviderError::HttpStatus(response.status().as_u16()));
        }
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?
            .to_bytes();
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(ProviderError::InvalidResponse(
                "YouTube player script exceeds 8 MiB".into(),
            ));
        }
        let script = String::from_utf8(bytes.to_vec())
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        *self
            .player_script
            .write()
            .map_err(|_| ProviderError::Unavailable)? = Some((Instant::now(), script.clone()));
        Ok(script)
    }

    /// Retrieves the unsynchronized lyrics text exposed by the video's YouTube
    /// Music Lyrics tab. Timed captions are handled separately by transcript APIs.
    pub async fn lyrics(&self, video_id: &str) -> Result<Vec<LyricLine>, ProviderError> {
        if self
            .auth
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .is_some()
        {
            self.ensure_session_context().await?;
        }
        if video_id.len() != 11
            || !video_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(ProviderError::Unavailable);
        }
        let next = self
            .post(
                "next",
                json!({"context": Self::context(), "videoId": video_id}),
            )
            .await?;
        let (browse_id, params) =
            parse_lyrics_browse_endpoint(&next).ok_or(ProviderError::Unavailable)?;
        let mut body = json!({"context": Self::context(), "browseId": browse_id});
        if let Some(params) = params {
            body["params"] = json!(params);
        }
        let page = self.post("browse", body).await?;
        Ok(parse_lyrics_page(&page))
    }

    /// Retrieves timed captions from YouTube's transcript endpoint. This is
    /// a last-resort lyrics source; captions may contain speech or music cues.
    pub async fn transcript_lyrics(&self, video_id: &str) -> Result<Vec<LyricLine>, ProviderError> {
        if self
            .auth
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .is_some()
        {
            self.ensure_session_context().await?;
        }
        if video_id.len() != 11
            || !video_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(ProviderError::Unavailable);
        }
        let mut protobuf = Vec::with_capacity(video_id.len() + 2);
        protobuf.push(10);
        protobuf.push(video_id.len() as u8);
        protobuf.extend_from_slice(video_id.as_bytes());
        let response = self
            .post(
                "get_transcript",
                json!({
                    "context": Self::context(),
                    "params": BASE64_STANDARD.encode(protobuf),
                }),
            )
            .await?;
        Ok(parse_transcript_cues(&response))
    }

    pub fn lyrics_blocking(&self, video_id: &str) -> Result<Vec<LyricLine>, ProviderError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        runtime.block_on(self.lyrics(video_id))
    }

    pub fn transcript_lyrics_blocking(
        &self,
        video_id: &str,
    ) -> Result<Vec<LyricLine>, ProviderError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        runtime.block_on(self.transcript_lyrics(video_id))
    }
}

#[async_trait::async_trait]
impl MusicProvider for YouTubeMusicProvider {
    fn provider_id(&self) -> &'static str {
        "youtube"
    }
    fn display_name(&self) -> &'static str {
        "YouTube Music"
    }
    fn is_configured(&self) -> bool {
        true
    }

    async fn search(&self, query: &str) -> Result<Vec<Track>, ProviderError> {
        if self
            .auth
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .is_some()
        {
            self.ensure_session_context().await?;
        }
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let response = self
            .post(
                "search",
                json!({"context": Self::context(), "query": query.trim()}),
            )
            .await?;
        parse_search_tracks(&response)
    }

    async fn resolve_stream(&self, track: &Track) -> Result<Vec<StreamVariant>, ProviderError> {
        if self
            .auth
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .is_some()
        {
            self.ensure_session_context().await?;
        }
        let video_id = track
            .id
            .0
            .strip_prefix("youtube:")
            .ok_or(ProviderError::Unavailable)?;
        if video_id.is_empty() || video_id.len() > 64 {
            return Err(ProviderError::Unavailable);
        }
        let signed_in = self
            .auth
            .read()
            .map_err(|_| ProviderError::Unavailable)?
            .is_some();
        let clients = if signed_in {
            [
                ("WEB_REMIX", CLIENT_VERSION, CLIENT_NAME),
                ("WEB", "2.20260708.00.00", "1"),
                ("ANDROID_MUSIC", "8.39.42", "21"),
                ("IOS", "21.26.4", "5"),
                ("MWEB", "2.20260708.00.00", "2"),
            ]
        } else {
            [
                ("WEB_REMIX", CLIENT_VERSION, CLIENT_NAME),
                ("WEB", "2.20260708.00.00", "1"),
                ("MWEB", "2.20260708.00.00", "2"),
                ("ANDROID_MUSIC", "8.39.42", "21"),
                ("IOS", "21.26.4", "5"),
            ]
        };
        let mut last_error = ProviderError::Unavailable;
        for (name, version, id) in clients {
            let response = self
                .post_with_client(
                    "player",
                    json!({
                        "context": Self::context(),
                        "videoId": video_id,
                        "contentCheckOk": true,
                        "racyCheckOk": true
                    }),
                    name,
                    version,
                    id,
                )
                .await;
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    if matches!(
                        &error,
                        ProviderError::RateLimited { .. } | ProviderError::Network(_)
                    ) {
                        return Err(error);
                    }
                    last_error = error;
                    continue;
                }
            };
            match parse_player_audio_formats(&response, None) {
                Ok(variants) if !variants.is_empty() => return Ok(variants),
                Ok(_) | Err(ProviderError::Unsupported) => {
                    match self.fetch_player_script(video_id).await {
                        Ok(script) => match PlayerJsCipher::new(&script) {
                            Some(cipher) => {
                                match parse_player_audio_formats(&response, Some(&cipher)) {
                                    Ok(variants) if !variants.is_empty() => return Ok(variants),
                                    Ok(_) => last_error = ProviderError::Unsupported,
                                    Err(error) => last_error = error,
                                }
                            }
                            None => last_error = ProviderError::Unsupported,
                        },
                        Err(error) => last_error = error,
                    }
                }
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }
}

fn parse_search_tracks(root: &Value) -> Result<Vec<Track>, ProviderError> {
    let mut renderers = Vec::new();
    collect_renderers(root, &mut renderers);
    let mut seen = std::collections::HashSet::new();
    let mut tracks = Vec::new();
    for renderer in renderers {
        let video_id = renderer.pointer("/playlistItemData/videoId")
            .and_then(Value::as_str)
            .or_else(|| renderer.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId").and_then(Value::as_str));
        let Some(video_id) = video_id else {
            continue;
        };
        if !seen.insert(video_id.to_owned()) {
            continue;
        }
        let columns = renderer.get("flexColumns").and_then(Value::as_array);
        let title = columns
            .and_then(|items| items.first())
            .map(runs_text)
            .unwrap_or_default();
        if title.trim().is_empty() {
            continue;
        }
        let subtitle = columns
            .and_then(|items| items.get(1))
            .map(runs_text)
            .unwrap_or_default();
        let parts = subtitle
            .split(" • ")
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>();
        let duration_ms = parts.last().and_then(|part| parse_duration_ms(part));
        let artist = parts
            .iter()
            .find(|part| {
                parse_duration_ms(part).is_none()
                    && !matches!(
                        part.to_ascii_lowercase().as_str(),
                        "song" | "video" | "album" | "single" | "episode"
                    )
            })
            .copied()
            .unwrap_or("Unknown artist")
            .to_owned();
        let album = parts
            .iter()
            .skip(1)
            .find(|part| {
                parse_duration_ms(part).is_none()
                    && !matches!(
                        part.to_ascii_lowercase().as_str(),
                        "song" | "video" | "album" | "single" | "episode"
                    )
            })
            .filter(|candidate| *candidate != &artist)
            .map(|value| (*value).to_owned());
        let artwork_url = renderer
            .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
            .and_then(Value::as_array)
            .and_then(|items| items.last())
            .and_then(|item| item.get("url"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        tracks.push(Track {
            id: TrackId(format!("youtube:{video_id}")),
            title,
            artist,
            album,
            duration_ms,
            artwork_url,
        });
    }
    Ok(tracks)
}

fn parse_player_audio_formats(
    response: &Value,
    cipher: Option<&PlayerJsCipher>,
) -> Result<Vec<StreamVariant>, ProviderError> {
    let status = response
        .pointer("/playabilityStatus/status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if status == "LOGIN_REQUIRED" {
        return Err(ProviderError::AuthenticationRequired);
    }
    if status != "OK" {
        return Err(ProviderError::Unavailable);
    }
    let mut variants = Vec::new();
    for format in response
        .pointer("/streamingData/adaptiveFormats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(
            response
                .pointer("/streamingData/formats")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
    {
        let mime = format
            .get("mimeType")
            .and_then(Value::as_str)
            .map(|value| value.split(';').next().unwrap_or(value));
        if !mime.is_some_and(|value| value.starts_with("audio/")) {
            continue;
        }
        let Some(url) = format_stream_url(format, cipher) else {
            continue;
        };
        let Ok(parsed) = Url::parse(&url) else {
            continue;
        };
        if parsed.scheme() != "https" {
            continue;
        }
        let bitrate = format
            .get("bitrate")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value / 1000).ok());
        let expires_at_epoch_ms = parsed
            .query_pairs()
            .find(|(key, _)| key == "expire")
            .and_then(|(_, value)| value.parse::<u64>().ok())
            .map(|seconds| seconds.saturating_mul(1000));
        variants.push(StreamVariant {
            url,
            mime_type: mime.map(str::to_owned),
            bitrate,
            expires_at_epoch_ms,
        });
    }
    variants.sort_by_key(|variant| variant.bitrate.unwrap_or(0));
    variants.dedup_by(|left, right| left.url == right.url);
    if variants.is_empty() {
        return Err(ProviderError::Unsupported);
    }
    Ok(variants)
}

/// Resolves direct URLs and both pre-signed and player-JS-encrypted formats.
/// A format is never returned with an undeciphered signature or `n` throttle.
fn format_stream_url(format: &Value, cipher: Option<&PlayerJsCipher>) -> Option<String> {
    if let Some(url) = format.get("url").and_then(Value::as_str) {
        return transform_throttle_parameter(url, cipher);
    }
    let cipher_text = format
        .get("signatureCipher")
        .or_else(|| format.get("cipher"))?
        .as_str()?;
    let values = url::form_urlencoded::parse(cipher_text.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<std::collections::HashMap<_, _>>();
    let mut url = Url::parse(values.get("url")?).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let signature = if let Some(signature) = values.get("sig").or_else(|| values.get("signature")) {
        signature.clone()
    } else {
        cipher?.decipher_signature(values.get("s")?)?
    };
    let parameter = values.get("sp").map(String::as_str).unwrap_or("signature");
    if !matches!(parameter, "signature" | "sig") {
        return None;
    }
    if url.query_pairs().any(|(key, _)| key == parameter) {
        return None;
    }
    url.query_pairs_mut().append_pair(parameter, &signature);
    transform_throttle_parameter(url.as_str(), cipher)
}

fn transform_throttle_parameter(url: &str, cipher: Option<&PlayerJsCipher>) -> Option<String> {
    let mut url = Url::parse(url).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let throttle = url
        .query_pairs()
        .find(|(key, _)| key == "n")
        .map(|(_, value)| value.into_owned());
    if let Some(throttle) = throttle {
        let transformed = cipher?.transform_n(&throttle)?;
        let pairs = url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        url.set_query(None);
        for (key, value) in pairs {
            url.query_pairs_mut()
                .append_pair(&key, if key == "n" { &transformed } else { &value });
        }
    }
    Some(url.into())
}

fn collect_renderers<'a>(node: &'a Value, out: &mut Vec<&'a Value>) {
    match node {
        Value::Object(object) => {
            if let Some(renderer) = object.get("musicResponsiveListItemRenderer") {
                out.push(renderer);
            }
            for child in object.values() {
                collect_renderers(child, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                collect_renderers(child, out);
            }
        }
        _ => {}
    }
}

fn collect_named_objects<'a>(node: &'a Value, name: &str, out: &mut Vec<&'a Value>) {
    match node {
        Value::Object(object) => {
            if let Some(value) = object.get(name).filter(|value| value.is_object()) {
                out.push(value);
            }
            for child in object.values() {
                collect_named_objects(child, name, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                collect_named_objects(child, name, out);
            }
        }
        _ => {}
    }
}

fn youtube_text(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Array(items) => items.iter().map(youtube_text).collect(),
        Value::Object(object) => {
            if let Some(text) = object
                .get("text")
                .or_else(|| object.get("simpleText"))
                .and_then(Value::as_str)
            {
                text.to_owned()
            } else {
                object.values().map(youtube_text).collect()
            }
        }
        _ => String::new(),
    }
}

fn parse_lyrics_browse_endpoint(next: &Value) -> Option<(String, Option<String>)> {
    let mut tabs = Vec::new();
    collect_named_objects(next, "tabRenderer", &mut tabs);
    let selected = tabs.iter().find(|tab| {
        let title = tab.get("title").map(youtube_text).unwrap_or_default();
        title.eq_ignore_ascii_case("lyrics")
    });
    let mut endpoints = Vec::new();
    if let Some(tab) = selected {
        collect_named_objects(tab, "browseEndpoint", &mut endpoints);
    }
    if endpoints.is_empty() {
        collect_named_objects(next, "browseEndpoint", &mut endpoints);
    }
    let endpoint = endpoints.first()?;
    let browse_id = endpoint.get("browseId")?.as_str()?.to_owned();
    let params = endpoint
        .get("params")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some((browse_id, params))
}

fn parse_lyrics_page(page: &Value) -> Vec<LyricLine> {
    let mut shelves = Vec::new();
    collect_named_objects(page, "musicDescriptionShelfRenderer", &mut shelves);
    let text = shelves
        .first()
        .and_then(|shelf| shelf.get("description"))
        .map(youtube_text)
        .unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| LyricLine {
            start_ms: 0,
            text: line.to_owned(),
            words: Vec::new(),
        })
        .collect()
}

fn parse_transcript_cues(response: &Value) -> Vec<LyricLine> {
    let mut cues = Vec::new();
    collect_named_objects(response, "transcriptCueRenderer", &mut cues);
    let mut lines = cues
        .iter()
        .filter_map(|cue| {
            let start_ms = cue.get("startOffsetMs").and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_str().and_then(|text| text.parse::<u64>().ok()))
            })?;
            let text = cue
                .get("cue")
                .map(youtube_text)
                .unwrap_or_default()
                .trim_matches(|character: char| character.is_whitespace() || character == '♪')
                .to_owned();
            (!text.is_empty()).then_some(LyricLine {
                start_ms,
                text,
                words: Vec::new(),
            })
        })
        .collect::<Vec<_>>();
    lines.sort_by_key(|line| line.start_ms);
    lines
}

fn validate_auth(auth: &YouTubeAuth) -> Result<(), ProviderError> {
    let cookie = auth.cookie.trim();
    if cookie.is_empty()
        || cookie.len() > 32 * 1024
        || cookie.contains(['\r', '\n'])
        || auth.auth_user.is_empty()
        || !auth.auth_user.bytes().all(|byte| byte.is_ascii_digit())
        || auth.auth_user.len() > 2
        || auth
            .page_id
            .as_ref()
            .is_some_and(|value| value.len() > 256 || value.contains(['\r', '\n']))
        || auth
            .visitor_data
            .as_ref()
            .is_some_and(|value| value.len() > 512 || value.contains(['\r', '\n']))
    {
        return Err(ProviderError::InvalidResponse(
            "invalid YouTube session configuration".into(),
        ));
    }
    if sapisid_from_cookie(cookie).is_none() {
        return Err(ProviderError::AuthenticationRequired);
    }
    Ok(())
}

fn extract_config_value(html: &str, key: &str) -> Option<String> {
    let marker = format!("\"{key}\"");
    let after_key = html.get(html.find(&marker)? + marker.len()..)?;
    let after_colon = after_key.get(after_key.find(':')? + 1..)?.trim_start();
    if let Some(quoted) = after_colon.strip_prefix('"') {
        let mut value = String::new();
        let mut escaped = false;
        for character in quoted.chars() {
            if escaped {
                value.push(character);
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                return Some(value);
            } else {
                value.push(character);
            }
        }
        None
    } else {
        let value = after_colon.split([',', '}', '\n', '\r']).next()?.trim();
        (!value.is_empty()).then(|| value.to_owned())
    }
}

fn sapisid_from_cookie(cookie: &str) -> Option<String> {
    ["SAPISID", "__Secure-3PAPISID", "__Secure-1PAPISID"]
        .into_iter()
        .find_map(|wanted| {
            cookie.split(';').find_map(|entry| {
                let (name, value) = entry.trim().split_once('=')?;
                (name.trim() == wanted && !value.trim().is_empty()).then(|| value.trim().to_owned())
            })
        })
}

fn sapisid_hash(sapisid: &str, origin: &str) -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let digest = sha1(format!("{timestamp} {sapisid} {origin}").as_bytes());
    let encoded = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("SAPISIDHASH {timestamp}_{encoded}")
}

// Small, dependency-free SHA-1 implementation for Google's SAPISIDHASH header.
// This is not used for passwords, signatures or general-purpose cryptography.
fn sha1(input: &[u8]) -> [u8; 20] {
    let mut message = input.to_vec();
    let bit_len = (message.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    let mut h = [
        0x67452301_u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    for block in message.as_chunks::<64>().0 {
        let mut words = [0_u32; 80];
        for (index, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            words[index] = u32::from_be_bytes(*chunk);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (index, word) in words.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut digest = [0_u8; 20];
    for (index, value) in h.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&value.to_be_bytes());
    }
    digest
}

fn runs_text(value: &Value) -> String {
    value
        .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(Value::as_array)
        .map(|runs| {
            runs.iter()
                .filter_map(|run| run.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default()
}

fn parse_duration_ms(value: &str) -> Option<u64> {
    let mut parts = value.trim().split(':').rev();
    let seconds = parts.next()?.parse::<u64>().ok()?;
    let minutes = parts.next()?.parse::<u64>().ok()?;
    let hours = parts
        .next()
        .map(str::parse::<u64>)
        .transpose()
        .ok()
        .flatten()
        .unwrap_or(0);
    if seconds >= 60 || minutes >= 60 && hours > 0 {
        return None;
    }
    Some(
        hours
            .saturating_mul(3_600_000)
            .saturating_add(minutes.saturating_mul(60_000))
            .saturating_add(seconds.saturating_mul(1000)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_innertube_search_fixture_into_provider_qualified_tracks() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../platforms/web/fixtures/innertube/search-songs.json"
        ))
        .unwrap();
        let tracks = parse_search_tracks(&fixture).unwrap();
        assert!(!tracks.is_empty());
        assert!(
            tracks
                .iter()
                .all(|track| track.id.0.starts_with("youtube:"))
        );
        let let_down = tracks
            .iter()
            .find(|track| track.title == "Let Down")
            .unwrap();
        assert_eq!(let_down.artist, "Radiohead");
        assert_eq!(let_down.duration_ms, Some(300_000));
        assert!(
            let_down
                .artwork_url
                .as_deref()
                .is_some_and(|url| url.starts_with("https://"))
        );
    }

    #[test]
    fn ignores_non_track_rows_and_deduplicates_video_ids() {
        let root = json!({"rows": [
            {"musicResponsiveListItemRenderer": {"playlistItemData": {"videoId": "abc"}, "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Track"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist • 2:30"}]}}}
            ]}},
            {"musicResponsiveListItemRenderer": {"playlistItemData": {"videoId": "abc"}, "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Duplicate"}]}}}
            ]}},
            {"musicResponsiveListItemRenderer": {"flexColumns": []}}
        ]});
        let tracks = parse_search_tracks(&root).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].duration_ms, Some(150_000));
    }

    #[test]
    fn player_response_filters_video_formats_and_extracts_expiry_and_bitrate() {
        let response = json!({
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [
                    {"mimeType": "video/mp4; codecs=avc1", "url": "https://media.example/video", "bitrate": 900000},
                    {"mimeType": "audio/webm; codecs=opus", "url": "https://media.example/audio?expire=1900000000", "bitrate": 160000}
                ]
            }
        });
        let variants = parse_player_audio_formats(&response, None).unwrap();
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].mime_type.as_deref(), Some("audio/webm"));
        assert_eq!(variants[0].bitrate, Some(160));
        assert_eq!(variants[0].expires_at_epoch_ms, Some(1_900_000_000_000));
    }

    #[test]
    fn accepts_pre_signed_signature_cipher_but_never_returns_undeciphered_s_values() {
        let signed = json!({"signatureCipher": "url=https%3A%2F%2Fmedia.example%2Faudio%3Fexpire%3D1900000000&sp=sig&sig=already-deciphered"});
        let url = format_stream_url(&signed, None).unwrap();
        let parsed = Url::parse(&url).unwrap();
        assert_eq!(
            parsed
                .query_pairs()
                .find(|(key, _)| key == "sig")
                .map(|(_, value)| value.into_owned())
                .as_deref(),
            Some("already-deciphered")
        );

        let encrypted = json!({"signatureCipher": "url=https%3A%2F%2Fmedia.example%2Faudio&s=encrypted-signature&sp=sig"});
        assert_eq!(format_stream_url(&encrypted, None), None);
        let insecure =
            json!({"signatureCipher": "url=http%3A%2F%2Fmedia.example%2Faudio&sig=valid"});
        assert_eq!(format_stream_url(&insecure, None), None);
    }

    #[test]
    fn decipher_resolves_encrypted_signature_and_transforms_throttle_parameter() {
        let player_script = r#"
            var SigOps = {
                swap: function(a, b) { var c = a[0]; a[0] = a[b % a.length]; a[b] = c; },
                reverse: function(a) { a.reverse(); }
            };
            function sigTransform(a) {
                a = a.split(""); SigOps.swap(a, 2); SigOps.reverse(a); return a.join("");
            }
            function nTransform(a) { return a.split("").reverse().join(""); }
            var signature = "x"; var q = signature||sigTransform(x);
            n&&(n=nTransform(n));
        "#;
        let cipher = PlayerJsCipher::new(player_script).unwrap();
        let encrypted = json!({
            "mimeType": "audio/webm; codecs=opus",
            "bitrate": 160000,
            "signatureCipher": "url=https%3A%2F%2Fmedia.example%2Faudio%3Fn%3Dabcdef&sp=sig&s=abcdef"
        });
        let url = format_stream_url(&encrypted, Some(&cipher)).unwrap();
        let parsed = Url::parse(&url).unwrap();
        assert_eq!(
            parsed
                .query_pairs()
                .find(|(key, _)| key == "sig")
                .map(|(_, value)| value.into_owned())
                .as_deref(),
            Some("fedabc")
        );
        assert_eq!(
            parsed
                .query_pairs()
                .find(|(key, _)| key == "n")
                .map(|(_, value)| value.into_owned())
                .as_deref(),
            Some("fedcba")
        );
    }

    #[test]
    fn player_response_classifies_login_required_separately() {
        let response = json!({"playabilityStatus": {"status": "LOGIN_REQUIRED"}});
        assert_eq!(
            parse_player_audio_formats(&response, None),
            Err(ProviderError::AuthenticationRequired)
        );
    }

    #[test]
    fn extracts_youtube_music_lyrics_tab_browse_endpoint() {
        let next = json!({"contents":{"singleColumnMusicWatchNextResultsRenderer":{"tabbedRenderer":{"watchNextTabbedResultsRenderer":{"tabs":[
            {"tabRenderer":{"title":"Up next","endpoint":{"browseEndpoint":{"browseId":"UP_NEXT"}}}},
            {"tabRenderer":{"title":"Lyrics","endpoint":{"browseEndpoint":{"browseId":"MPLY_TEST","params":"lyrics-params"}}}}
        ]}}}}});
        assert_eq!(
            parse_lyrics_browse_endpoint(&next),
            Some(("MPLY_TEST".into(), Some("lyrics-params".into())))
        );
    }

    #[test]
    fn parses_real_youtube_music_lyrics_tab_fixture_as_unsynced_lines() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../platforms/web/fixtures/lyrics/youtube-music-lyrics-tab.json"
        ))
        .unwrap();
        let lines = parse_lyrics_page(&fixture);
        assert!(lines.len() >= 20);
        assert_eq!(lines[0].text, "Come on, come on");
        assert!(
            lines
                .iter()
                .all(|line| line.start_ms == 0 && line.words.is_empty())
        );
    }

    #[test]
    fn builds_youtube_transcript_protobuf_params_and_parses_timed_cues() {
        let video_id = "abcdefghijk";
        let mut protobuf = vec![10, video_id.len() as u8];
        protobuf.extend_from_slice(video_id.as_bytes());
        assert_eq!(BASE64_STANDARD.encode(protobuf), "CgthYmNkZWZnaGlqaw==");

        let response = json!({"segments": [
            {"transcriptCueRenderer":{"startOffsetMs":"1250","cue":{"runs":[{"text":"♪ Hello"}]}}},
            {"transcriptCueRenderer":{"startOffsetMs":"2500","cue":{"runs":[{"text":"world ♪"}]}}}
        ]});
        let lines = parse_transcript_cues(&response);
        assert_eq!(lines[0].start_ms, 1_250);
        assert_eq!(lines[0].text, "Hello");
        assert_eq!(lines[1].start_ms, 2_500);
        assert_eq!(lines[1].text, "world");
    }

    #[test]
    fn sapisid_hash_matches_sha1_vector_and_extracts_preferred_cookie() {
        let digest = sha1(b"abc");
        assert_eq!(
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            sapisid_from_cookie("SID=sid; __Secure-3PAPISID=third; SAPISID=first").as_deref(),
            Some("first")
        );
        let header = sapisid_hash("secret", "https://music.youtube.com");
        let (_, signature) = header.split_once('_').unwrap();
        assert!(header.starts_with("SAPISIDHASH "));
        assert_eq!(signature.len(), 40);
        assert!(signature.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn authenticated_session_requires_valid_sapisid_and_rejects_header_injection() {
        let valid = YouTubeAuth {
            cookie: "SAPISID=secret; SID=session".into(),
            auth_user: "2".into(),
            page_id: Some("brand-channel".into()),
            visitor_data: Some("CgValidVisitorData".into()),
        };
        assert!(validate_auth(&valid).is_ok());
        let no_sapisid = YouTubeAuth {
            cookie: "SID=session".into(),
            ..valid.clone()
        };
        assert_eq!(
            validate_auth(&no_sapisid),
            Err(ProviderError::AuthenticationRequired)
        );
        let injected = YouTubeAuth {
            cookie: "SAPISID=secret\r\nX-Evil: yes".into(),
            ..valid
        };
        assert!(matches!(
            validate_auth(&injected),
            Err(ProviderError::InvalidResponse(_))
        ));
    }

    #[test]
    fn extracts_signed_in_session_scope_without_evaluating_page_scripts() {
        let shell = r#"<script>ytcfg.set({"LOGGED_IN":true,"SESSION_INDEX":"4","VISITOR_DATA":"CgVisitorDataEncoded","DELEGATED_SESSION_ID":"brand-page"});</script>"#;
        assert_eq!(
            extract_config_value(shell, "LOGGED_IN").as_deref(),
            Some("true")
        );
        assert_eq!(
            extract_config_value(shell, "SESSION_INDEX").as_deref(),
            Some("4")
        );
        assert_eq!(
            extract_config_value(shell, "VISITOR_DATA").as_deref(),
            Some("CgVisitorDataEncoded")
        );
        assert_eq!(
            extract_config_value(shell, "DELEGATED_SESSION_ID").as_deref(),
            Some("brand-page")
        );
        assert_eq!(
            extract_config_value("{\"LOGGED_IN\":false}", "LOGGED_IN").as_deref(),
            Some("false")
        );
        assert_eq!(extract_config_value("{}", "VISITOR_DATA"), None);
    }
}
