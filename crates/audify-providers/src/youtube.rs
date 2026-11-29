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
use url::Url;

const API_BASE: &str = "https://music.youtube.com/youtubei/v1";
const CLIENT_VERSION: &str = "1.20260707.12.00";
const CLIENT_NAME: &str = "67";
const USER_AGENT_VALUE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";

type YouTubeHttpClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// Anonymous YouTube Music catalogue and direct-format stream adapter.
///
/// This intentionally does not pretend to support authenticated account actions,
/// decipher signatureCipher, or PoToken-gated player responses yet.
pub struct YouTubeMusicProvider {
    client: YouTubeHttpClient,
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
        }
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
        if client_name == "WEB_REMIX" || client_name == "WEB" {
            builder = builder
                .header("Origin", "https://music.youtube.com")
                .header("Referer", "https://music.youtube.com/")
                .header("X-Origin", "https://music.youtube.com");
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

    /// Retrieves the unsynchronized lyrics text exposed by the video's YouTube
    /// Music Lyrics tab. Timed captions are handled separately by transcript APIs.
    pub async fn lyrics(&self, video_id: &str) -> Result<Vec<LyricLine>, ProviderError> {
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
        let video_id = track
            .id
            .0
            .strip_prefix("youtube:")
            .ok_or(ProviderError::Unavailable)?;
        if video_id.is_empty() || video_id.len() > 64 {
            return Err(ProviderError::Unavailable);
        }
        let clients = [
            ("WEB_REMIX", CLIENT_VERSION, CLIENT_NAME),
            ("ANDROID_MUSIC", "8.39.42", "21"),
            ("IOS", "21.26.4", "5"),
            ("WEB", "2.20260708.00.00", "1"),
        ];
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
            match parse_player_audio_formats(&response) {
                Ok(variants) if !variants.is_empty() => return Ok(variants),
                Ok(_) => last_error = ProviderError::Unsupported,
                Err(error @ ProviderError::AuthenticationRequired) => last_error = error,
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

fn parse_player_audio_formats(response: &Value) -> Result<Vec<StreamVariant>, ProviderError> {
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
        let Some(url) = format.get("url").and_then(Value::as_str) else {
            continue;
        };
        let Ok(parsed) = Url::parse(url) else {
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
            url: url.to_owned(),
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
        let variants = parse_player_audio_formats(&response).unwrap();
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].mime_type.as_deref(), Some("audio/webm"));
        assert_eq!(variants[0].bitrate, Some(160));
        assert_eq!(variants[0].expires_at_epoch_ms, Some(1_900_000_000_000));
    }

    #[test]
    fn player_response_classifies_login_required_separately() {
        let response = json!({"playabilityStatus": {"status": "LOGIN_REQUIRED"}});
        assert_eq!(
            parse_player_audio_formats(&response),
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
}
