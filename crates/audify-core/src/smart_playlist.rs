use crate::Track;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SmartPlaylistSort {
    #[default]
    LibraryOrder,
    MostPlayed,
    RecentlyPlayed,
    RecentlyAdded,
    Title,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct SmartPlaylistListening {
    pub plays: u32,
    pub listened_ms: u64,
    pub last_played_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct SmartPlaylistDefinition {
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub liked_only: bool,
    pub added_within_days: Option<u32>,
    pub exclude_recent_history: bool,
    pub played_within_days: Option<u32>,
    pub not_played_within_days: Option<u32>,
    pub minimum_plays: Option<u32>,
    pub sort_by: SmartPlaylistSort,
    pub max_tracks: usize,
    pub paused: bool,
    pub included_song_ids: Vec<String>,
}

impl Default for SmartPlaylistDefinition {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            artists: Vec::new(),
            liked_only: false,
            added_within_days: None,
            exclude_recent_history: false,
            played_within_days: None,
            not_played_within_days: None,
            minimum_plays: None,
            sort_by: SmartPlaylistSort::LibraryOrder,
            max_tracks: 100,
            paused: false,
            included_song_ids: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartPlaylistCandidate {
    pub track: Track,
    pub artists: Vec<String>,
    pub added_at_seconds: Option<u64>,
}

pub struct SmartPlaylistEngine;

impl SmartPlaylistEngine {
    pub const MAX_PLAYLISTS: usize = 100;
    pub const MAX_TRACKS: usize = 500;
    pub const MAX_ARTISTS: usize = 20;
    pub const MAX_AGE_DAYS: u32 = 3650;

    pub fn validate(definition: &SmartPlaylistDefinition) -> Result<(), String> {
        if definition.id.trim().is_empty() {
            return Err("Playlist ID is required".into());
        }
        if definition.title.trim().is_empty() {
            return Err("Playlist name is required".into());
        }
        if definition.title.chars().count() > 80 {
            return Err("Playlist name must be 80 characters or fewer".into());
        }
        if definition.artists.len() > Self::MAX_ARTISTS {
            return Err(format!("Choose at most {} artists", Self::MAX_ARTISTS));
        }
        if definition
            .artists
            .iter()
            .any(|artist| artist.trim().is_empty())
        {
            return Err("Artist names cannot be blank".into());
        }
        for (label, days) in [
            ("Added-within", definition.added_within_days),
            ("Played-within", definition.played_within_days),
            ("Not-played-within", definition.not_played_within_days),
        ] {
            if days.is_some_and(|value| !(1..=Self::MAX_AGE_DAYS).contains(&value)) {
                return Err(format!(
                    "{label} period must be between 1 and {} days",
                    Self::MAX_AGE_DAYS
                ));
            }
        }
        if definition
            .minimum_plays
            .is_some_and(|plays| !(1..=10_000).contains(&plays))
        {
            return Err("Minimum plays must be between 1 and 10,000".into());
        }
        if !(1..=Self::MAX_TRACKS).contains(&definition.max_tracks) {
            return Err(format!(
                "Track limit must be between 1 and {}",
                Self::MAX_TRACKS
            ));
        }
        if definition.artists.is_empty()
            && !definition.liked_only
            && definition.added_within_days.is_none()
            && !definition.exclude_recent_history
            && definition.played_within_days.is_none()
            && definition.not_played_within_days.is_none()
            && definition.minimum_plays.is_none()
            && definition.sort_by == SmartPlaylistSort::LibraryOrder
        {
            return Err("Add at least one rule".into());
        }
        Ok(())
    }

    pub fn evaluate(
        definition: &SmartPlaylistDefinition,
        library: &[SmartPlaylistCandidate],
        liked_ids: &HashSet<String>,
        recent_history_ids: &HashSet<String>,
        now_epoch_seconds: u64,
        listening: &HashMap<String, SmartPlaylistListening>,
    ) -> Vec<Track> {
        if definition.paused || Self::validate(definition).is_err() {
            return Vec::new();
        }
        let added_cutoff = definition
            .added_within_days
            .map(|days| now_epoch_seconds.saturating_sub(u64::from(days) * 86_400));
        let played_cutoff_ms = definition
            .played_within_days
            .map(|days| now_epoch_seconds.saturating_sub(u64::from(days) * 86_400) * 1000);
        let not_played_cutoff_ms = definition
            .not_played_within_days
            .map(|days| now_epoch_seconds.saturating_sub(u64::from(days) * 86_400) * 1000);
        let artists: HashSet<String> = definition
            .artists
            .iter()
            .map(|artist| artist.trim().to_lowercase())
            .collect();
        let mut seen = HashSet::new();
        let mut filtered: Vec<&SmartPlaylistCandidate> = library
            .iter()
            .filter(|candidate| !candidate.track.id.0.trim().is_empty())
            .filter(|candidate| seen.insert(candidate.track.id.0.as_str()))
            .filter(|candidate| {
                let id = candidate.track.id.0.as_str();
                let stats = listening.get(id).copied().unwrap_or_default();
                let artist_match = artists.is_empty()
                    || std::iter::once(candidate.track.artist.as_str())
                        .chain(candidate.artists.iter().map(String::as_str))
                        .any(|artist| artists.contains(&artist.trim().to_lowercase()));
                artist_match
                    && (!definition.liked_only || liked_ids.contains(id))
                    && added_cutoff.is_none_or(|cutoff| {
                        candidate
                            .added_at_seconds
                            .is_some_and(|added| added >= cutoff)
                    })
                    && (!definition.exclude_recent_history || !recent_history_ids.contains(id))
                    && played_cutoff_ms.is_none_or(|cutoff| {
                        stats.last_played_at_ms.is_some_and(|last| last >= cutoff)
                    })
                    && not_played_cutoff_ms.is_none_or(|cutoff| {
                        stats.last_played_at_ms.is_none_or(|last| last < cutoff)
                    })
                    && definition
                        .minimum_plays
                        .is_none_or(|minimum| stats.plays >= minimum)
            })
            .collect();

        match definition.sort_by {
            SmartPlaylistSort::LibraryOrder => {}
            SmartPlaylistSort::MostPlayed => filtered.sort_by(|left, right| {
                let left_stats = listening.get(&left.track.id.0).copied().unwrap_or_default();
                let right_stats = listening
                    .get(&right.track.id.0)
                    .copied()
                    .unwrap_or_default();
                right_stats
                    .plays
                    .cmp(&left_stats.plays)
                    .then_with(|| right_stats.listened_ms.cmp(&left_stats.listened_ms))
                    .then_with(|| {
                        left.track
                            .title
                            .to_lowercase()
                            .cmp(&right.track.title.to_lowercase())
                    })
            }),
            SmartPlaylistSort::RecentlyPlayed => filtered.sort_by(|left, right| {
                let left_time = listening
                    .get(&left.track.id.0)
                    .and_then(|stats| stats.last_played_at_ms)
                    .unwrap_or(0);
                let right_time = listening
                    .get(&right.track.id.0)
                    .and_then(|stats| stats.last_played_at_ms)
                    .unwrap_or(0);
                right_time.cmp(&left_time).then_with(|| {
                    left.track
                        .title
                        .to_lowercase()
                        .cmp(&right.track.title.to_lowercase())
                })
            }),
            SmartPlaylistSort::RecentlyAdded => filtered.sort_by(|left, right| {
                right
                    .added_at_seconds
                    .unwrap_or(0)
                    .cmp(&left.added_at_seconds.unwrap_or(0))
                    .then_with(|| {
                        left.track
                            .title
                            .to_lowercase()
                            .cmp(&right.track.title.to_lowercase())
                    })
            }),
            SmartPlaylistSort::Title => filtered.sort_by(|left, right| {
                left.track
                    .title
                    .to_lowercase()
                    .cmp(&right.track.title.to_lowercase())
            }),
        }

        let by_id: HashMap<&str, &SmartPlaylistCandidate> = library
            .iter()
            .map(|candidate| (candidate.track.id.0.as_str(), candidate))
            .collect();
        let mut output = Vec::new();
        let mut output_ids = HashSet::new();
        for id in &definition.included_song_ids {
            if let Some(candidate) = by_id.get(id.as_str())
                && output_ids.insert(id.as_str())
            {
                output.push(candidate.track.clone());
            }
            if output.len() >= definition.max_tracks {
                return output;
            }
        }
        for candidate in filtered {
            if output_ids.insert(candidate.track.id.0.as_str()) {
                output.push(candidate.track.clone());
            }
            if output.len() >= definition.max_tracks {
                break;
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: &str, title: &str, artist: &str, added: u64) -> SmartPlaylistCandidate {
        SmartPlaylistCandidate {
            track: Track {
                id: crate::TrackId(id.into()),
                title: title.into(),
                artist: artist.into(),
                album: None,
                duration_ms: Some(180_000),
                artwork_url: None,
            },
            artists: Vec::new(),
            added_at_seconds: Some(added),
        }
    }

    fn definition() -> SmartPlaylistDefinition {
        SmartPlaylistDefinition {
            id: "liked-recent".into(),
            title: "Liked recently".into(),
            liked_only: true,
            added_within_days: Some(30),
            max_tracks: 10,
            ..SmartPlaylistDefinition::default()
        }
    }

    #[test]
    fn validates_rule_presence_limits_and_required_fields() {
        let mut rule = definition();
        assert!(SmartPlaylistEngine::validate(&rule).is_ok());
        rule.title.clear();
        assert!(
            SmartPlaylistEngine::validate(&rule)
                .unwrap_err()
                .contains("name")
        );
        rule.title = "x".repeat(81);
        assert!(
            SmartPlaylistEngine::validate(&rule)
                .unwrap_err()
                .contains("80")
        );
        rule.title = "Valid".into();
        rule.max_tracks = 501;
        assert!(
            SmartPlaylistEngine::validate(&rule)
                .unwrap_err()
                .contains("Track limit")
        );
    }

    #[test]
    fn evaluates_liked_added_and_artist_rules_without_duplicate_tracks() {
        let library = vec![
            candidate("a", "Alpha", "Artist One", 990_000),
            candidate("b", "Beta", "Artist Two", 990_000),
            candidate("a", "Duplicate", "Artist One", 990_000),
        ];
        let liked = HashSet::from(["a".to_string(), "b".to_string()]);
        let mut rule = definition();
        rule.artists = vec!["artist one".into()];
        let result = SmartPlaylistEngine::evaluate(
            &rule,
            &library,
            &liked,
            &HashSet::new(),
            1_000_000,
            &HashMap::new(),
        );
        assert_eq!(
            result
                .iter()
                .map(|track| track.id.0.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
    }

    #[test]
    fn sorts_by_play_count_and_keeps_explicit_additions_first() {
        let library = vec![
            candidate("a", "Alpha", "Artist", 10),
            candidate("b", "Beta", "Artist", 20),
        ];
        let listening = HashMap::from([
            (
                "a".into(),
                SmartPlaylistListening {
                    plays: 2,
                    listened_ms: 50,
                    last_played_at_ms: Some(100),
                },
            ),
            (
                "b".into(),
                SmartPlaylistListening {
                    plays: 8,
                    listened_ms: 80,
                    last_played_at_ms: Some(200),
                },
            ),
        ]);
        let mut rule = SmartPlaylistDefinition {
            id: "popular".into(),
            title: "Popular".into(),
            sort_by: SmartPlaylistSort::MostPlayed,
            ..SmartPlaylistDefinition::default()
        };
        rule.included_song_ids = vec!["a".into()];
        let result = SmartPlaylistEngine::evaluate(
            &rule,
            &library,
            &HashSet::new(),
            &HashSet::new(),
            300,
            &listening,
        );
        assert_eq!(
            result
                .iter()
                .map(|track| track.id.0.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn paused_or_invalid_smart_playlists_return_no_generated_tracks() {
        let library = vec![candidate("a", "Alpha", "Artist", 10)];
        let mut rule = definition();
        rule.paused = true;
        assert!(
            SmartPlaylistEngine::evaluate(
                &rule,
                &library,
                &HashSet::new(),
                &HashSet::new(),
                100,
                &HashMap::new()
            )
            .is_empty()
        );
        rule.paused = false;
        rule.liked_only = false;
        rule.added_within_days = None;
        assert!(
            SmartPlaylistEngine::evaluate(
                &rule,
                &library,
                &HashSet::new(),
                &HashSet::new(),
                100,
                &HashMap::new()
            )
            .is_empty()
        );
    }
}
