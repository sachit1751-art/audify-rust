use audify_core::{MusicProvider, ProviderError, StreamVariant, Track, TrackId};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use des::{
    Des,
    cipher::{BlockDecrypt, KeyInit},
};
use http_body_util::{BodyExt, Empty};
use hyper::{
    Method, Request, StatusCode,
    header::{ACCEPT, USER_AGENT},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

const API_URL: &str = "https://www.jiosaavn.com/api.php";
const DES_KEY: &[u8; 8] = b"38346591";
type JioSaavnHttpClient = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

pub struct JioSaavnProvider {
    client: JioSaavnHttpClient,
}

impl Default for JioSaavnProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl JioSaavnProvider {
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

    fn endpoint(&self, call: &str, extra: &[(&str, &str)]) -> Result<Url, ProviderError> {
        let mut url = Url::parse(API_URL)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        url.query_pairs_mut()
            .append_pair("__call", call)
            .append_pair("_format", "json")
            .append_pair("_marker", "0")
            .append_pair("api_version", "4")
            .append_pair("ctx", "android");
        for (key, value) in extra {
            url.query_pairs_mut().append_pair(key, value);
        }
        Ok(url)
    }

    async fn get_json(&self, url: Url) -> Result<Value, ProviderError> {
        let request = Request::builder()
            .method(Method::GET)
            .uri(url.as_str())
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 Chrome/134.0 Mobile Safari/537.36")
            .header("Accept-Language", "en-IN,en;q=0.9")
            .header("Cookie", "explicit_content=1")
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
        if !status.is_success() {
            return Err(ProviderError::HttpStatus(status.as_u16()));
        }
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?
            .to_bytes();
        serde_json::from_slice(&body)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))
    }

    fn map_song(raw: RawSong) -> Option<Track> {
        if raw.id.trim().is_empty() {
            return None;
        }
        let artist = raw
            .more_info
            .artist_map
            .primary_artists
            .iter()
            .map(|artist| artist.name.trim())
            .filter(|artist| !artist.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let duration_seconds = value_as_u64(&raw.more_info.duration);
        let artwork = raw
            .image
            .replace("150x150", "500x500")
            .replace("50x50", "500x500")
            .replace("http://", "https://");
        Some(Track {
            id: TrackId(format!("jiosaavn:{}", raw.id)),
            title: raw.title,
            artist: if artist.is_empty() {
                "Unknown Artist".into()
            } else {
                artist
            },
            album: nonempty(raw.more_info.album),
            duration_ms: duration_seconds.map(|seconds| seconds.saturating_mul(1000)),
            artwork_url: nonempty(artwork),
        })
    }

    fn remote_id<'a>(&self, track: &'a Track) -> Result<&'a str, ProviderError> {
        track
            .id
            .0
            .strip_prefix("jiosaavn:")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                ProviderError::InvalidResponse("track does not belong to JioSaavn".into())
            })
    }

    async fn song_details(&self, song_id: &str) -> Result<RawSong, ProviderError> {
        let url = self.endpoint("song.getDetails", &[("pids", song_id)])?;
        let root = self.get_json(url).await?;
        parse_song_details(&root, song_id)
    }
}

fn parse_song_details(root: &Value, song_id: &str) -> Result<RawSong, ProviderError> {
    let item = root
        .get("songs")
        .and_then(Value::as_array)
        .and_then(|songs| songs.first())
        .or_else(|| root.get(song_id))
        .or_else(|| {
            root.as_object()
                .and_then(|object| object.values().find(|value| value.is_object()))
        })
        .ok_or_else(|| {
            ProviderError::InvalidResponse("JioSaavn returned no song details".into())
        })?;
    serde_json::from_value(item.clone())
        .map_err(|error| ProviderError::InvalidResponse(error.to_string()))
}

#[async_trait::async_trait]
impl MusicProvider for JioSaavnProvider {
    fn provider_id(&self) -> &'static str {
        "jiosaavn"
    }

    fn display_name(&self) -> &'static str {
        "JioSaavn"
    }

    fn is_configured(&self) -> bool {
        true
    }

    async fn search(&self, query: &str) -> Result<Vec<Track>, ProviderError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let url = self.endpoint(
            "search.getResults",
            &[("q", query), ("p", "1"), ("n", "20")],
        )?;
        let root = self.get_json(url).await?;
        let results = root
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ProviderError::InvalidResponse(
                    "JioSaavn search response has no results array".into(),
                )
            })?;
        let mut tracks = Vec::with_capacity(results.len());
        for result in results {
            let raw: RawSong = serde_json::from_value(result.clone())
                .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
            if let Some(track) = Self::map_song(raw) {
                tracks.push(track);
            }
        }
        Ok(tracks)
    }

    async fn resolve_stream(&self, track: &Track) -> Result<Vec<StreamVariant>, ProviderError> {
        let song_id = self.remote_id(track)?;
        let details = self.song_details(song_id).await?;
        let encrypted = details.more_info.encrypted_media_url.trim();
        if encrypted.is_empty() {
            return Err(ProviderError::Unavailable);
        }
        let decrypted = decrypt_media_url(encrypted)?;
        let (url, bitrate) = select_best_rendition(&decrypted, is_true(&details.more_info.has_320));
        if bitrate.is_some_and(|bitrate| bitrate <= 96) {
            return Err(ProviderError::Unavailable);
        }
        Ok(vec![StreamVariant {
            url,
            mime_type: Some("audio/mp4".into()),
            bitrate,
            expires_at_epoch_ms: None,
        }])
    }
}

fn decrypt_media_url(encrypted: &str) -> Result<String, ProviderError> {
    let mut bytes = STANDARD.decode(encrypted.trim()).map_err(|error| {
        ProviderError::InvalidResponse(format!("invalid JioSaavn media URL encoding: {error}"))
    })?;
    if bytes.is_empty() || bytes.len() % 8 != 0 {
        return Err(ProviderError::InvalidResponse(
            "invalid encrypted JioSaavn media URL length".into(),
        ));
    }
    let cipher = Des::new_from_slice(DES_KEY)
        .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
    let (blocks, _) = bytes.as_chunks_mut::<8>();
    for chunk in blocks {
        let block = des::cipher::Block::<Des>::from_mut_slice(&mut chunk[..]);
        cipher.decrypt_block(block);
    }
    let padding = *bytes.last().unwrap_or(&0) as usize;
    if !(1..=8).contains(&padding)
        || bytes[bytes.len() - padding..]
            .iter()
            .any(|byte| *byte as usize != padding)
    {
        return Err(ProviderError::InvalidResponse(
            "invalid JioSaavn media URL padding".into(),
        ));
    }
    bytes.truncate(bytes.len() - padding);
    String::from_utf8(bytes).map_err(|error| {
        ProviderError::InvalidResponse(format!("JioSaavn media URL is not UTF-8: {error}"))
    })
}

fn select_best_rendition(decrypted_url: &str, supports_320: bool) -> (String, Option<u32>) {
    let path_end = decrypted_url
        .find(['?', '#'])
        .unwrap_or(decrypted_url.len());
    for (quality, extension) in ["mp4", "aac", "mp3"]
        .into_iter()
        .flat_map(|extension| [48, 96, 160, 320].map(|quality| (quality, extension)))
    {
        let marker = format!("_{quality}.{extension}");
        if let Some(start) = decrypted_url[..path_end].rfind(&marker) {
            if supports_320 {
                let mut upgraded = decrypted_url.to_string();
                upgraded.replace_range(start..start + marker.len(), &format!("_320.{extension}"));
                return (upgraded, Some(320));
            }
            return (decrypted_url.to_string(), Some(quality));
        }
    }
    (decrypted_url.to_string(), None)
}

fn is_true(value: &Value) -> bool {
    value.as_bool().unwrap_or_else(|| {
        value
            .as_str()
            .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
    })
}

fn value_as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
}

fn nonempty(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

#[derive(Deserialize)]
struct RawSong {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    image: String,
    #[serde(default, rename = "more_info")]
    more_info: RawMoreInfo,
}

#[derive(Default, Deserialize)]
struct RawMoreInfo {
    #[serde(default)]
    album: String,
    #[serde(default)]
    duration: Value,
    #[serde(default, rename = "encrypted_media_url")]
    encrypted_media_url: String,
    #[serde(default, rename = "320kbps")]
    has_320: Value,
    #[serde(default, rename = "artistMap")]
    artist_map: RawArtistMap,
}

#[derive(Default, Deserialize)]
struct RawArtistMap {
    #[serde(default)]
    primary_artists: Vec<RawArtist>,
}

#[derive(Deserialize)]
struct RawArtist {
    #[serde(default)]
    name: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use des::cipher::BlockEncrypt;

    #[test]
    fn maps_jiosaavn_search_rows_to_provider_qualified_tracks() {
        let raw: RawSong = serde_json::from_value(serde_json::json!({
            "id": "song-1",
            "title": "Night Drive",
            "image": "http://img.example/150x150.jpg",
            "more_info": {
                "album": "After Dark",
                "duration": "215",
                "artistMap": { "primary_artists": [{"name":"Artist A"},{"name":"Artist B"}] }
            }
        }))
        .unwrap();
        let track = JioSaavnProvider::map_song(raw).unwrap();
        assert_eq!(track.id.0, "jiosaavn:song-1");
        assert_eq!(track.artist, "Artist A, Artist B");
        assert_eq!(track.album.as_deref(), Some("After Dark"));
        assert_eq!(track.duration_ms, Some(215_000));
        assert_eq!(
            track.artwork_url.as_deref(),
            Some("https://img.example/500x500.jpg")
        );
    }

    #[test]
    fn parses_both_supported_jiosaavn_song_details_envelopes() {
        let song = serde_json::json!({
            "id": "song-2",
            "title": "After Hours",
            "more_info": { "encrypted_media_url": "ciphertext", "320kbps": "true" }
        });
        let keyed =
            parse_song_details(&serde_json::json!({"song-2": song.clone()}), "song-2").unwrap();
        let enveloped =
            parse_song_details(&serde_json::json!({"songs": [song]}), "song-2").unwrap();
        assert_eq!(keyed.id, "song-2");
        assert_eq!(enveloped.id, "song-2");
        assert_eq!(keyed.more_info.encrypted_media_url, "ciphertext");
        assert!(is_true(&enveloped.more_info.has_320));
    }

    #[test]
    fn rejects_empty_jiosaavn_song_details_payloads() {
        assert!(matches!(
            parse_song_details(&serde_json::json!({}), "missing"),
            Err(ProviderError::InvalidResponse(_))
        ));
    }

    #[test]
    fn decrypts_jiosaavn_des_ecb_pkcs5_media_urls() {
        let cipher = Des::new_from_slice(DES_KEY).unwrap();
        let plaintext = b"https://cdn.example/song_96.mp4";
        let padding = 8 - (plaintext.len() % 8);
        let mut encrypted = plaintext.to_vec();
        encrypted.extend(std::iter::repeat_n(padding as u8, padding));
        let (blocks, _) = encrypted.as_chunks_mut::<8>();
        for chunk in blocks {
            let block = des::cipher::Block::<Des>::from_mut_slice(&mut chunk[..]);
            cipher.encrypt_block(block);
        }
        let encoded = STANDARD.encode(encrypted);
        assert_eq!(
            decrypt_media_url(&encoded).unwrap(),
            String::from_utf8(plaintext.to_vec()).unwrap()
        );
    }

    #[test]
    fn upgrades_only_catalogue_confirmed_320_renditions_and_preserves_query() {
        let source = "https://cdn.example/song_96.mp4?token=abc&expires=10";
        let (url, bitrate) = select_best_rendition(source, true);
        assert_eq!(url, "https://cdn.example/song_320.mp4?token=abc&expires=10");
        assert_eq!(bitrate, Some(320));
        let (url, bitrate) = select_best_rendition(source, false);
        assert_eq!(url, source);
        assert_eq!(bitrate, Some(96));
    }

    #[test]
    fn refuses_invalid_ciphertext_and_rejects_foreign_track_ids() {
        assert!(decrypt_media_url("not-base64!").is_err());
        let provider = JioSaavnProvider::new();
        let foreign = Track {
            id: TrackId("youtube:123".into()),
            title: "Track".into(),
            artist: "Artist".into(),
            album: None,
            duration_ms: None,
            artwork_url: None,
        };
        assert!(matches!(
            provider.remote_id(&foreign),
            Err(ProviderError::InvalidResponse(_))
        ));
    }
}
