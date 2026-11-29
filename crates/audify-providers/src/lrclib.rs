use audify_core::{LyricLine, LyricWord, ProviderError, Track};
use bytes::Bytes;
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
use serde_json::Value;
use url::Url;

const BASE_URL: &str = "https://lrclib.net/api";
const USER_AGENT_VALUE: &str = "Audify-Rust/0.1.0 (https://github.com/sachit1751-art/audify-rust)";

type LyricsHttpClient = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

/// LRCLIB line/word-synchronized lyrics provider. Exact metadata lookup is tried
/// first; a strict title/artist/duration-matched search is the fallback.
#[derive(Clone)]
pub struct LrcLibProvider {
    client: LyricsHttpClient,
}

impl Default for LrcLibProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LrcLibProvider {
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

    pub async fn lyrics(&self, track: &Track) -> Result<Vec<LyricLine>, ProviderError> {
        let title = clean_title(&track.title);
        let artist = clean_artist(&track.artist);
        if title.is_empty() || artist.is_empty() {
            return Ok(Vec::new());
        }
        let duration_seconds = track.duration_ms.unwrap_or_default() / 1000;
        if let Some(lrc) = self.exact_match(&title, &artist, duration_seconds).await? {
            let lines = parse_lrc(&lrc);
            if !lines.is_empty() {
                return Ok(lines);
            }
        }
        let hits = self.search(&title, &artist).await?;
        let Some(lrc) = best_search_hit(&hits, &title, &artist, duration_seconds) else {
            return Ok(Vec::new());
        };
        Ok(parse_lrc(lrc))
    }

    pub fn lyrics_blocking(&self, track: &Track) -> Result<Vec<LyricLine>, ProviderError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        runtime.block_on(self.lyrics(track))
    }

    async fn exact_match(
        &self,
        title: &str,
        artist: &str,
        duration: u64,
    ) -> Result<Option<String>, ProviderError> {
        let mut url = Url::parse(&format!("{BASE_URL}/get"))
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        url.query_pairs_mut()
            .append_pair("track_name", title)
            .append_pair("artist_name", artist)
            .append_pair("duration", &duration.to_string());
        match self.get_json(url).await {
            Ok(value) => Ok(value
                .get("syncedLyrics")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned)),
            Err(ProviderError::HttpStatus(404)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn search(&self, title: &str, artist: &str) -> Result<Vec<Value>, ProviderError> {
        let mut url = Url::parse(&format!("{BASE_URL}/search"))
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        url.query_pairs_mut()
            .append_pair("track_name", title)
            .append_pair("artist_name", artist);
        let value = self.get_json(url).await?;
        value.as_array().cloned().ok_or_else(|| {
            ProviderError::InvalidResponse("LRCLIB search response was not an array".into())
        })
    }

    async fn get_json(&self, url: Url) -> Result<Value, ProviderError> {
        let request = Request::get(url.as_str())
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, USER_AGENT_VALUE)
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
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|error| ProviderError::Network(error.to_string()))?
            .to_bytes();
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(ProviderError::InvalidResponse(
                "LRCLIB response exceeds 8 MiB".into(),
            ));
        }
        serde_json::from_slice(&bytes)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))
    }
}

fn best_search_hit<'a>(
    hits: &'a [Value],
    title: &str,
    artist: &str,
    duration: u64,
) -> Option<&'a str> {
    let wanted_title = identity(&clean_title(title));
    let wanted_artist = identity(&clean_artist(artist));
    hits.iter()
        .filter_map(|hit| {
            let lyrics = hit.get("syncedLyrics")?.as_str()?.trim();
            if lyrics.is_empty() {
                return None;
            }
            let candidate_title = identity(&clean_title(hit.get("trackName")?.as_str()?));
            if candidate_title != wanted_title {
                return None;
            }
            let candidate_artists = hit
                .get("artistName")?
                .as_str()?
                .split([',', '&'])
                .map(|value| identity(&clean_artist(value)))
                .collect::<Vec<_>>();
            if !candidate_artists.contains(&wanted_artist) {
                return None;
            }
            let distance = hit
                .get("duration")
                .and_then(Value::as_f64)
                .map(|seconds| (seconds - duration as f64).abs())
                .unwrap_or(0.0);
            if duration > 0 && distance > 5.0 {
                return None;
            }
            Some((lyrics, distance))
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(lyrics, _)| lyrics)
}

fn clean_title(title: &str) -> String {
    let mut result = title.trim().to_owned();
    for marker in [
        "| Official Video",
        "| Official Audio",
        "[Official Video]",
        "[Official Audio]",
        "[Lyrics]",
    ] {
        if let Some(index) = result
            .to_ascii_lowercase()
            .find(&marker.to_ascii_lowercase())
        {
            result.truncate(index);
        }
    }
    for prefix in ["(feat.", "(ft.", "(featuring", "(from "] {
        if let Some(index) = result.to_ascii_lowercase().find(prefix)
            && result[index..].ends_with(')')
        {
            result.truncate(index);
        }
    }
    result
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned()
}

fn clean_artist(artist: &str) -> String {
    artist
        .trim()
        .strip_suffix(" - Topic")
        .unwrap_or(artist.trim())
        .trim()
        .to_owned()
}

fn identity(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_alphanumeric() || character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for source_line in lrc.lines() {
        let mut remainder = source_line.trim();
        let mut stamps = Vec::new();
        while let Some((stamp, consumed)) = parse_stamp_prefix(remainder, '[', ']') {
            stamps.push(stamp);
            remainder = &remainder[consumed..];
        }
        if stamps.is_empty() {
            continue;
        }
        let text = strip_word_stamps(remainder).trim().to_owned();
        let words = parse_word_stamps(remainder);
        for start_ms in stamps {
            lines.push(LyricLine {
                start_ms,
                text: text.clone(),
                words: words.clone(),
            });
        }
    }
    lines.sort_by_key(|line| line.start_ms);
    let all = lines;
    let mut kept = all
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            if !line.text.is_empty() {
                return Some(line.clone());
            }
            let Some(next) = all.get(index + 1) else {
                return Some(line.clone());
            };
            (next.start_ms.saturating_sub(line.start_ms) >= 10_000).then(|| line.clone())
        })
        .collect::<Vec<_>>();
    if kept
        .first()
        .is_some_and(|line| !line.text.is_empty() && line.start_ms >= 10_000)
    {
        kept.insert(
            0,
            LyricLine {
                start_ms: 0,
                text: String::new(),
                words: Vec::new(),
            },
        );
    }
    kept
}

fn parse_word_stamps(text: &str) -> Vec<LyricWord> {
    let mut marks = Vec::<(u64, usize, usize)>::new();
    let mut cursor = 0;
    while let Some(relative) = text[cursor..].find('<') {
        let start = cursor + relative;
        let Some(close_relative) = text[start..].find('>') else {
            break;
        };
        let end = start + close_relative + 1;
        if let Some((time, _)) = parse_stamp_prefix(&text[start..end], '<', '>') {
            marks.push((time, start, end));
        }
        cursor = end;
    }
    marks
        .iter()
        .enumerate()
        .filter_map(|(index, (start_ms, _, end))| {
            let next = marks
                .get(index + 1)
                .map(|mark| mark.1)
                .unwrap_or(text.len());
            let word = text[*end..next].to_owned();
            (!word.is_empty()).then(|| LyricWord {
                start_ms: *start_ms,
                end_ms: marks.get(index + 1).map(|mark| mark.0).unwrap_or(*start_ms),
                text: word,
            })
        })
        .collect()
}

fn strip_word_stamps(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    while cursor < text.len() {
        if text[cursor..].starts_with('<')
            && let Some(close) = text[cursor..].find('>')
        {
            let end = cursor + close + 1;
            if parse_stamp_prefix(&text[cursor..end], '<', '>').is_some() {
                cursor = end;
                continue;
            }
        }
        let character = text[cursor..]
            .chars()
            .next()
            .expect("cursor is on a char boundary");
        output.push(character);
        cursor += character.len_utf8();
    }
    output
}

fn parse_stamp_prefix(value: &str, open: char, close: char) -> Option<(u64, usize)> {
    if !value.starts_with(open) {
        return None;
    }
    let end = value.find(close)?;
    let stamp = &value[open.len_utf8()..end];
    let (minutes, seconds) = stamp.split_once(':')?;
    let (seconds, fraction) = seconds.split_once(['.', ':']).unwrap_or((seconds, ""));
    let minutes = minutes.parse::<u64>().ok()?;
    let seconds = seconds.parse::<u64>().ok()?;
    if seconds >= 60 {
        return None;
    }
    let fraction_ms = match fraction.len() {
        2 => fraction.parse::<u64>().ok()?.saturating_mul(10),
        3 => fraction.parse::<u64>().ok()?,
        0 => 0,
        _ => return None,
    };
    Some((
        minutes
            .saturating_mul(60_000)
            .saturating_add(seconds.saturating_mul(1_000))
            .saturating_add(fraction_ms),
        end + close.len_utf8(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_real_lrclib_fixture_with_intro_and_instrumental_gaps() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../platforms/web/fixtures/lyrics/lrclib-get.json"
        ))
        .unwrap();
        let lines = parse_lrc(fixture["syncedLyrics"].as_str().unwrap());
        assert!(lines.len() > 30);
        assert_eq!(lines[0].start_ms, 0);
        assert_eq!(lines[1].start_ms, 22_070);
        assert_eq!(lines[1].text, "Transport");
    }

    #[test]
    fn matches_search_hit_by_exact_title_artist_and_near_duration() {
        let hits = vec![
            json!({"trackName":"Let Down (Live)","artistName":"Radiohead","duration":299,"syncedLyrics":"wrong edit"}),
            json!({"trackName":"Let Down","artistName":"Radiohead","duration":300,"syncedLyrics":"correct"}),
            json!({"trackName":"Let Down","artistName":"Other","duration":300,"syncedLyrics":"wrong artist"}),
        ];
        assert_eq!(
            best_search_hit(&hits, "Let Down", "Radiohead - Topic", 300),
            Some("correct")
        );
    }

    #[test]
    fn parses_enhanced_word_timing_and_multiple_line_timestamps() {
        let lines = parse_lrc("[00:01.00][00:02.00]<00:01.00>Hello <00:01.40>world");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].end_ms, 1_400);
    }
}
