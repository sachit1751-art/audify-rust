use std::collections::BTreeSet;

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
use serde::Deserialize;
use url::Url;

const BASE_URL: &str = "https://lrc.red/";
const USER_AGENT_VALUE: &str = "Audify-Rust/0.1.0 (https://github.com/sachit1751-art/audify-rust)";
type LyricsHttpClient = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

#[derive(Clone)]
pub struct LrcRedProvider {
    client: LyricsHttpClient,
}

impl Default for LrcRedProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LrcRedProvider {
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

    pub async fn lyrics(
        &self,
        track: &Track,
        isrc: Option<&str>,
    ) -> Result<Vec<LyricLine>, ProviderError> {
        let known = isrc.and_then(document_url);
        if let Some(url) = known.as_deref() {
            match self.get_text(url).await {
                Ok(document) => {
                    let lines = parse_ttml(&document);
                    if !lines.is_empty() {
                        return Ok(lines);
                    }
                }
                Err(ProviderError::HttpStatus(404)) => {}
                Err(error) => return Err(error),
            }
        }
        let hit = self
            .search(
                &track.title,
                &track.artist,
                track.duration_ms.unwrap_or_default(),
            )
            .await?;
        let Some(hit) = hit else {
            return Ok(Vec::new());
        };
        let Some(url) = document_url(&hit.isrc) else {
            return Ok(Vec::new());
        };
        if known.as_deref() == Some(url.as_str()) {
            return Ok(Vec::new());
        }
        let document = match self.get_text(&url).await {
            Ok(document) => document,
            Err(ProviderError::HttpStatus(404)) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        Ok(parse_ttml(&document))
    }

    pub fn lyrics_blocking(
        &self,
        track: &Track,
        isrc: Option<&str>,
    ) -> Result<Vec<LyricLine>, ProviderError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        runtime.block_on(self.lyrics(track, isrc))
    }

    async fn search(
        &self,
        title: &str,
        artist: &str,
        duration_ms: u64,
    ) -> Result<Option<SearchHit>, ProviderError> {
        let mut url = Url::parse(&format!("{BASE_URL}search.json"))
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        url.query_pairs_mut()
            .append_pair("q", &format!("{} {}", title.trim(), artist.trim()));
        let body = self.get_text(url.as_str()).await?;
        let response: SearchResponse = serde_json::from_str(&body)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        Ok(best_hit(&response.hits, title, artist, duration_ms).cloned())
    }

    async fn get_text(&self, url: &str) -> Result<String, ProviderError> {
        let request = Request::get(url)
            .header(
                ACCEPT,
                "application/json,application/ttml+xml,application/xml,text/xml,*/*",
            )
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
                "lrc.red response exceeds 8 MiB".into(),
            ));
        }
        String::from_utf8(bytes.to_vec())
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))
    }
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    hits: Vec<SearchHit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct SearchHit {
    isrc: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    artist: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
}

pub fn document_url(isrc: &str) -> Option<String> {
    let isrc = isrc.trim().to_ascii_uppercase();
    let bytes = isrc.as_bytes();
    (bytes.len() == 12
        && bytes[0..2].iter().all(u8::is_ascii_uppercase)
        && bytes[2..5]
            .iter()
            .all(|value| value.is_ascii_uppercase() || value.is_ascii_digit())
        && bytes[5..].iter().all(u8::is_ascii_digit))
    .then(|| format!("{BASE_URL}s/{isrc}.ttml"))
}

fn best_hit<'a>(
    hits: &'a [SearchHit],
    title: &str,
    artist: &str,
    duration_ms: u64,
) -> Option<&'a SearchHit> {
    let wanted_title = core_title(title);
    let wanted_version = version_words(title);
    let wanted_artists = artist_names(artist);
    let duration = duration_ms as f64 / 1000.0;
    hits.iter()
        .filter(|hit| {
            let Some(candidate_title) = hit.title.as_deref() else {
                return false;
            };
            if document_url(&hit.isrc).is_none()
                || core_title(candidate_title) != wanted_title
                || version_words(candidate_title) != wanted_version
            {
                return false;
            }
            let candidates = artist_names(hit.artist.as_deref().unwrap_or_default());
            (wanted_artists.is_empty()
                || candidates.iter().any(|name| wanted_artists.contains(name)))
                && (duration_ms == 0
                    || hit
                        .duration
                        .is_none_or(|candidate| (candidate - duration).abs() <= 3.0))
        })
        .min_by(|left, right| {
            let distance = |hit: &SearchHit| {
                hit.duration
                    .map(|value| (value - duration).abs())
                    .unwrap_or(0.0)
            };
            distance(left).total_cmp(&distance(right))
        })
}

fn core_title(title: &str) -> String {
    let without_brackets = strip_bracketed(title);
    identity(
        without_brackets
            .split(" - ")
            .next()
            .unwrap_or(&without_brackets),
    )
}

fn version_words(title: &str) -> BTreeSet<String> {
    let mut extras = String::new();
    let mut inside = false;
    for character in title.chars() {
        if character == '(' || character == '[' {
            inside = true;
            extras.push(' ');
        } else if character == ')' || character == ']' {
            inside = false;
            extras.push(' ');
        } else if inside {
            extras.push(character);
        }
    }
    extras.push_str(
        title
            .split_once(" - ")
            .map(|(_, suffix)| suffix)
            .unwrap_or(""),
    );
    identity(&extras)
        .split_whitespace()
        .filter(|word| VERSION_WORDS.contains(word))
        .map(str::to_owned)
        .collect()
}

fn strip_bracketed(title: &str) -> String {
    let mut result = String::new();
    let mut depth = 0_u8;
    for character in title.chars() {
        match character {
            '(' | '[' => {
                depth = depth.saturating_add(1);
                result.push(' ');
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                result.push(' ');
            }
            _ if depth == 0 => result.push(character),
            _ => {}
        }
    }
    result
}

fn artist_names(artist: &str) -> BTreeSet<String> {
    artist
        .split([',', '&', ';', '/'])
        .map(identity)
        .filter(|value| !value.is_empty())
        .collect()
}

fn identity(value: &str) -> String {
    value
        .chars()
        .flat_map(char::to_lowercase)
        .map(|character| {
            if character.is_alphanumeric() {
                character
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

const VERSION_WORDS: &[&str] = &[
    "live",
    "remix",
    "remixed",
    "mix",
    "acoustic",
    "unplugged",
    "instrumental",
    "karaoke",
    "cappella",
    "acapella",
    "demo",
    "edit",
    "version",
    "cover",
    "sped",
    "slowed",
    "reverb",
    "nightcore",
    "lofi",
    "orchestral",
    "extended",
];

#[derive(Clone)]
enum Piece {
    Text(String),
    Timed(String, u64, u64),
}

pub fn parse_ttml(source: &str) -> Vec<LyricLine> {
    let Ok(document) = roxmltree::Document::parse(source) else {
        return Vec::new();
    };
    let mut lines = document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "p")
        .filter_map(|paragraph| {
            let mut pieces = Vec::new();
            collect_pieces(paragraph, &mut pieces);
            let words = merge_pieces(&pieces);
            let begin = paragraph.attribute("begin").and_then(parse_time);
            if words.is_empty() {
                let text = paragraph.text().unwrap_or_default().trim().to_owned();
                let start_ms = begin?;
                return (!text.is_empty()).then_some(LyricLine {
                    start_ms,
                    text,
                    words: Vec::new(),
                });
            }
            let start_ms = begin
                .map(|value| value.min(words[0].start_ms))
                .unwrap_or(words[0].start_ms);
            let text = words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            Some(LyricLine {
                start_ms,
                text,
                words,
            })
        })
        .collect::<Vec<_>>();
    lines.sort_by_key(|line| line.start_ms);
    let original = lines.clone();
    lines.retain(|line| {
        if !line.text.is_empty() {
            return true;
        }
        let Some(next) = original
            .iter()
            .find(|candidate| candidate.start_ms > line.start_ms)
        else {
            return true;
        };
        next.start_ms.saturating_sub(line.start_ms) >= 10_000
    });
    if lines
        .first()
        .is_some_and(|line| line.start_ms >= 10_000 && !line.text.is_empty())
    {
        lines.insert(
            0,
            LyricLine {
                start_ms: 0,
                text: String::new(),
                words: Vec::new(),
            },
        );
    }
    lines
}

fn collect_pieces(node: roxmltree::Node<'_, '_>, pieces: &mut Vec<Piece>) {
    for child in node.children() {
        if child.is_text() {
            if let Some(text) = child.text()
                && !text.is_empty()
            {
                pieces.push(Piece::Text(text.to_owned()));
            }
        } else if child.is_element() {
            let begin = child.attribute("begin").and_then(parse_time);
            let end = child.attribute("end").and_then(parse_time);
            let has_timed_child = child
                .descendants()
                .skip(1)
                .any(|descendant| descendant.attribute("begin").is_some());
            if let (Some(begin), Some(end)) = (begin, end)
                && !has_timed_child
            {
                pieces.push(Piece::Timed(
                    child.text().unwrap_or_default().to_owned(),
                    begin,
                    end,
                ));
                continue;
            }
            collect_pieces(child, pieces);
        }
    }
}

fn merge_pieces(pieces: &[Piece]) -> Vec<LyricWord> {
    let mut words = Vec::new();
    let mut text = String::new();
    let mut start = 0;
    let mut end = 0;
    let mut active = false;
    let flush =
        |words: &mut Vec<LyricWord>, text: &mut String, start: u64, end: u64, active: &mut bool| {
            if *active && !text.trim().is_empty() {
                words.push(LyricWord {
                    start_ms: start,
                    end_ms: end.max(start),
                    text: std::mem::take(text),
                });
            } else {
                text.clear();
            }
            *active = false;
        };
    for piece in pieces {
        let (value, piece_start, piece_end) = match piece {
            Piece::Text(value) => (value.as_str(), None, None),
            Piece::Timed(value, start, end) => (value.as_str(), Some(*start), Some(*end)),
        };
        for segment in value.split_inclusive(char::is_whitespace) {
            if segment.chars().all(char::is_whitespace) {
                flush(&mut words, &mut text, start, end, &mut active);
                continue;
            }
            if let Some(value) = piece_start {
                if !active {
                    start = value;
                    active = true;
                }
                end = piece_end.unwrap_or(value);
            }
            text.push_str(segment);
            if segment.chars().last().is_some_and(char::is_whitespace) {
                flush(&mut words, &mut text, start, end, &mut active);
            }
        }
    }
    flush(&mut words, &mut text, start, end, &mut active);
    words
}

fn parse_time(value: &str) -> Option<u64> {
    let mut parts = value.split(':').collect::<Vec<_>>();
    let seconds = parts.pop()?;
    let (seconds, fraction) = seconds.split_once('.').unwrap_or((seconds, "0"));
    let seconds = seconds.parse::<f64>().ok()? + format!("0.{fraction}").parse::<f64>().ok()?;
    let minutes = parts.pop().unwrap_or("0").parse::<u64>().ok()?;
    let hours = parts.pop().unwrap_or("0").parse::<u64>().ok()?;
    Some(
        (hours
            .saturating_mul(3_600_000)
            .saturating_add(minutes.saturating_mul(60_000)) as f64
            + seconds * 1000.0)
            .round() as u64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn validates_isrc_before_constructing_document_url() {
        assert_eq!(
            document_url("gbaye9701374").as_deref(),
            Some("https://lrc.red/s/GBAYE9701374.ttml")
        );
        assert!(document_url("https://evil.example/GBAYE9701374").is_none());
        assert!(document_url("GBAYE97013745").is_none());
    }

    #[test]
    fn rejects_wrong_recordings_and_selects_closest_exact_recording() {
        let hits: Vec<SearchHit> = serde_json::from_str(include_str!(
            "../../../platforms/web/fixtures/lyrics/lrc-red-search.json"
        ))
        .ok()
        .and_then(|value: Value| serde_json::from_value(value["hits"].clone()).ok())
        .unwrap();
        let hit = best_hit(&hits, "Let Down", "Radiohead", 299_560).unwrap();
        assert_eq!(hit.isrc, "GBAYE9701374");
        assert!(best_hit(&hits, "Let Down (Live)", "Radiohead", 299_000).is_none());
    }

    #[test]
    fn parses_apple_ttml_syllables_into_timed_words() {
        let fixture = include_str!("../../../platforms/web/fixtures/lyrics/lrc-red-document.ttml");
        let lines = parse_ttml(fixture);
        assert!(lines.len() > 25);
        assert_eq!(lines[0].start_ms, 0);
        assert_eq!(lines[1].start_ms, 22_242);
        assert_eq!(lines[1].text, "Transport");
        assert_eq!(lines[1].words.len(), 1);
        assert!(lines[1].words[0].end_ms > lines[1].words[0].start_ms);
    }

    #[test]
    fn parses_line_synced_ttml_without_word_spans() {
        let lines = parse_ttml("<tt><body><p begin=\"0:01.250\">hello world</p></body></tt>");
        assert_eq!(lines[0].start_ms, 1_250);
        assert_eq!(lines[0].text, "hello world");
        assert!(lines[0].words.is_empty());
    }
}
