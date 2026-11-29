//! Rust port of the stable phone ↔ Wear OS Data Layer wire contract.
//! Keep these names byte-for-byte compatible with platforms/wearos/protocol.

pub const CAPABILITY_PHONE: &str = "audify_phone";
pub const CAPABILITY_WATCH: &str = "audify_watch";
pub const PATH_NOW_PLAYING: &str = "/audify/now_playing";
pub const PATH_QUEUE: &str = "/audify/queue";
pub const PATH_COMMAND: &str = "/audify/command";
pub const PATH_OUTPUTS: &str = "/audify/outputs";
pub const PATH_PODCASTS: &str = "/audify/podcasts";
pub const PATH_SPEAKER: &str = "/audify/speaker";
pub const PATH_STREAM: &str = "/audify/stream";
pub const PATH_WATCH_INFO_REQUEST: &str = "/audify/watch/info_request";
pub const PATH_WATCH_INFO: &str = "/audify/watch/info";
pub const PATH_APK: &str = "/audify/watch/apk";
pub const STREAM_OK: u8 = 0;
pub const STREAM_FAILED: u8 = 1;

pub const SPEAKER_LOAD: &str = "load";
pub const SPEAKER_AHEAD: &str = "ahead";
pub const SPEAKER_JUMP: &str = "jump";
pub const SPEAKER_PLAY: &str = "play";
pub const SPEAKER_PAUSE: &str = "pause";
pub const SPEAKER_SEEK: &str = "seek";
pub const SPEAKER_REPEAT: &str = "repeat";
pub const SPEAKER_VOLUME: &str = "volume";
pub const SPEAKER_STOP: &str = "stop";

pub const CMD_SYNC: &str = "sync";
pub const CMD_TOGGLE: &str = "toggle";
pub const CMD_NEXT: &str = "next";
pub const CMD_PREVIOUS: &str = "previous";
pub const CMD_LIKE: &str = "like";
pub const CMD_SHUFFLE: &str = "shuffle";
pub const CMD_REPEAT: &str = "repeat";
pub const CMD_VOLUME: &str = "volume";
pub const CMD_QUEUE: &str = "queue";
pub const CMD_SEEK: &str = "seek";
pub const CMD_SKIP_TO: &str = "skip_to";
pub const CMD_SKIP_TO_ENTRY: &str = "skip_to_entry";
pub const CMD_OUTPUTS: &str = "outputs";
pub const CMD_SELECT_OUTPUT: &str = "select_output";
pub const CMD_PODCASTS: &str = "podcasts";
pub const CMD_PODCAST_PLAY: &str = "podcast_play";
pub const CMD_SPEAKER_WATCH: &str = "speaker_watch";
pub const CMD_SPEAKER_STATUS: &str = "speaker_status";

pub const KEY_HAS_TRACK: &str = "has_track";
pub const KEY_MEDIA_ID: &str = "media_id";
pub const KEY_CURRENT_ENTRY_ID: &str = "current_entry_id";
pub const KEY_TITLE: &str = "title";
pub const KEY_ARTIST: &str = "artist";
pub const KEY_ALBUM: &str = "album";
pub const KEY_PLAYING: &str = "playing";
pub const KEY_ADVANCING: &str = "advancing";
pub const KEY_POSITION_MS: &str = "position_ms";
pub const KEY_POSITION_AT: &str = "position_at";
pub const KEY_DURATION_MS: &str = "duration_ms";
pub const KEY_SPEED: &str = "speed";
pub const KEY_HAS_PREVIOUS: &str = "has_previous";
pub const KEY_HAS_NEXT: &str = "has_next";
pub const KEY_LIKED: &str = "liked";
pub const KEY_CAN_LIKE: &str = "can_like";
pub const KEY_SHUFFLE: &str = "shuffle";
pub const KEY_REPEAT: &str = "repeat";
pub const KEY_THEME_PRIMARY: &str = "theme_primary";
pub const KEY_THEME_SECONDARY: &str = "theme_secondary";
pub const KEY_VOLUME: &str = "volume";
pub const KEY_VOLUME_MAX: &str = "volume_max";
pub const KEY_COLORS: &str = "colors";
pub const KEY_ART: &str = "art";
pub const KEY_ART_ID: &str = "art_id";
pub const KEY_OUTPUTS: &str = "outputs";
pub const KEY_OUTPUT_ID: &str = "output_id";
pub const KEY_OUTPUT_NAME: &str = "output_name";
pub const KEY_OUTPUT_KIND: &str = "output_kind";
pub const KEY_OUTPUT_ACTIVE: &str = "output_active";
pub const KEY_PODCAST_SHOWS: &str = "podcast_shows";
pub const KEY_PODCAST_EPISODES: &str = "podcast_episodes";
pub const KEY_PODCAST_FEED_ID: &str = "podcast_feed_id";
pub const KEY_PODCAST_SHOW_TITLE: &str = "podcast_show_title";
pub const KEY_PODCAST_DESCRIPTION: &str = "podcast_description";
pub const KEY_PODCAST_CATEGORY: &str = "podcast_category";
pub const KEY_PODCAST_EPISODE_ID: &str = "podcast_episode_id";
pub const KEY_PODCAST_EPISODE_TITLE: &str = "podcast_episode_title";
pub const KEY_PODCAST_PUBLISHED: &str = "podcast_published";
pub const KEY_PODCAST_DURATION_MS: &str = "podcast_duration_ms";
pub const KEY_PODCAST_POSITION_MS: &str = "podcast_position_ms";
pub const KEY_PODCAST_COMPLETED: &str = "podcast_completed";
pub const KEY_WATCH_SPEAKER: &str = "watch_speaker";
pub const KEY_TRACKS: &str = "tracks";
pub const KEY_URI: &str = "uri";
pub const KEY_STATE: &str = "state";
pub const KEY_ITEMS: &str = "items";
pub const KEY_INDEX: &str = "index";
pub const KEY_QUEUE_ENTRY_ID: &str = "queue_entry_id";
pub const KEY_QUEUE_ENTRY_ID_UNIQUE: &str = "queue_entry_id_unique";
pub const KEY_CURRENT_INDEX: &str = "current_index";
pub const KEY_QUEUE_MEDIA_ID: &str = "queue_media_id";
pub const KEY_VERSION_CODE: &str = "version_code";
pub const KEY_VERSION_NAME: &str = "version_name";
pub const KEY_APK_SHA256: &str = "apk_sha256";
pub const ART_PX: u32 = 240;
pub const ROW_ART_PX: u32 = 96;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkState {
    #[default]
    Connecting,
    NoPhone,
    Connected,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WearNowPlaying {
    pub media_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub advancing: bool,
    pub position_ms: u64,
    pub position_at_ms: u64,
    pub duration_ms: u64,
    pub speed: f32,
    pub has_previous: bool,
    pub has_next: bool,
    pub liked: bool,
    pub can_like: bool,
    pub shuffle: bool,
    /// Media3 repeat mode: 0 off, 1 one, 2 all.
    pub repeat_mode: i32,
    pub queue_entry_id: Option<String>,
    pub current_index: Option<i32>,
    pub volume: Option<(i32, i32)>,
}

impl WearNowPlaying {
    pub fn position_at(&self, wall_time_ms: u64) -> u64 {
        if !self.advancing || self.duration_ms == 0 {
            return self.position_ms;
        }
        let elapsed = wall_time_ms.saturating_sub(self.position_at_ms) as f64;
        let advanced = (elapsed * self.speed.max(0.0) as f64).round() as u64;
        self.position_ms
            .saturating_add(advanced)
            .min(self.duration_ms)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WearQueueRow {
    pub index: usize,
    pub title: String,
    pub artist: String,
    pub queue_entry_id: Option<String>,
    pub queue_entry_id_unique: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WearPhoneOutput {
    pub id: i32,
    pub name: String,
    pub kind: String,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WearPodcastEpisode {
    pub feed_id: String,
    pub episode_id: String,
    pub title: String,
    pub published: String,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub completed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WearPodcastShow {
    pub feed_id: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub episodes: Vec<WearPodcastEpisode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PodcastPlayRequest {
    pub feed_id: String,
    pub episode_id: String,
}

impl PodcastPlayRequest {
    /// Matches Kotlin String.length/substring: the prefix counts UTF-16 units,
    /// not UTF-8 bytes, so non-ASCII feed identifiers remain wire-compatible.
    pub fn encode(&self) -> String {
        format!(
            "{}:{}{}",
            self.feed_id.encode_utf16().count(),
            self.feed_id,
            self.episode_id
        )
    }

    pub fn decode(value: &str) -> Option<Self> {
        let (length, payload) = value.split_once(':')?;
        if length.is_empty()
            || length.len() > 8
            || !length.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        let units = length.parse::<usize>().ok()?;
        if units == 0 {
            return None;
        }
        let encoded = payload.encode_utf16().collect::<Vec<_>>();
        if encoded.len() <= units {
            return None;
        }
        let feed_id = String::from_utf16(&encoded[..units]).ok()?;
        let episode_id = String::from_utf16(&encoded[units..]).ok()?;
        (!feed_id.trim().is_empty() && !episode_id.trim().is_empty()).then_some(Self {
            feed_id,
            episode_id,
        })
    }
}

impl WearQueueRow {
    pub fn stable_key(&self) -> String {
        self.queue_entry_id
            .as_deref()
            .filter(|id| self.queue_entry_id_unique && !id.trim().is_empty())
            .map(|id| format!("entry:{id}"))
            .unwrap_or_else(|| format!("index:{}", self.index))
    }

    pub fn safe_jump_entry_id(&self) -> Option<&str> {
        self.queue_entry_id
            .as_deref()
            .filter(|id| self.queue_entry_id_unique && !id.trim().is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WearSnapshot {
    pub link: LinkState,
    pub heard: bool,
    pub now_playing: Option<WearNowPlaying>,
    pub queue: Vec<WearQueueRow>,
    pub queue_current_index: Option<usize>,
    pub outputs: Vec<WearPhoneOutput>,
    pub podcasts: Vec<WearPodcastShow>,
}

pub fn command_path(command: &str) -> Option<String> {
    let known = [
        CMD_SYNC,
        CMD_TOGGLE,
        CMD_NEXT,
        CMD_PREVIOUS,
        CMD_LIKE,
        CMD_SHUFFLE,
        CMD_REPEAT,
        CMD_VOLUME,
        CMD_QUEUE,
        CMD_SEEK,
        CMD_SKIP_TO,
        CMD_SKIP_TO_ENTRY,
        CMD_OUTPUTS,
        CMD_SELECT_OUTPUT,
        CMD_PODCASTS,
        CMD_PODCAST_PLAY,
        CMD_SPEAKER_WATCH,
        CMD_SPEAKER_STATUS,
    ];
    known
        .contains(&command)
        .then(|| format!("{PATH_COMMAND}/{command}"))
}

pub fn queue_entry_key(entry_id: Option<&str>, media_id: &str, index: usize) -> String {
    entry_id
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("legacy:{media_id}:{index}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> WearNowPlaying {
        WearNowPlaying {
            media_id: "youtube:abc".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            playing: true,
            advancing: true,
            position_ms: 10_000,
            position_at_ms: 1_000,
            duration_ms: 100_000,
            speed: 1.0,
            has_previous: true,
            has_next: true,
            liked: false,
            can_like: true,
            shuffle: false,
            repeat_mode: 0,
            queue_entry_id: Some("occurrence-1".into()),
            current_index: Some(2),
            volume: Some((4, 15)),
        }
    }

    #[test]
    fn protocol_paths_and_command_encoding_match_phone_contract() {
        assert_eq!(PATH_NOW_PLAYING, "/audify/now_playing");
        assert_eq!(PATH_QUEUE, "/audify/queue");
        assert_eq!(
            command_path(CMD_SKIP_TO_ENTRY).as_deref(),
            Some("/audify/command/skip_to_entry")
        );
        assert_eq!(command_path("unknown"), None);
    }

    #[test]
    fn playhead_extrapolates_only_when_phone_reports_advancing_and_clamps_to_duration() {
        let now = sample();
        assert_eq!(now.position_at(6_000), 15_000);
        let paused = WearNowPlaying {
            advancing: false,
            ..now.clone()
        };
        assert_eq!(paused.position_at(50_000), 10_000);
        let ended = WearNowPlaying {
            position_ms: 99_000,
            ..now
        };
        assert_eq!(ended.position_at(50_000), 100_000);
    }

    #[test]
    fn queue_keys_prefer_unique_occurrences_and_fall_back_to_index() {
        let unique = WearQueueRow {
            index: 4,
            title: "Song".into(),
            artist: "Artist".into(),
            queue_entry_id: Some("q-4".into()),
            queue_entry_id_unique: true,
        };
        assert_eq!(unique.stable_key(), "entry:q-4");
        assert_eq!(unique.safe_jump_entry_id(), Some("q-4"));
        let duplicate = WearQueueRow {
            queue_entry_id_unique: false,
            ..unique
        };
        assert_eq!(duplicate.stable_key(), "index:4");
        assert_eq!(duplicate.safe_jump_entry_id(), None);
    }

    #[test]
    fn legacy_queue_entry_key_is_deterministic() {
        assert_eq!(queue_entry_key(None, "media:one", 3), "legacy:media:one:3");
        assert_eq!(queue_entry_key(Some("occ-3"), "media:one", 3), "occ-3");
    }

    #[test]
    fn podcast_play_payload_matches_kotlin_length_prefix_including_utf16_ids() {
        let request = PodcastPlayRequest {
            feed_id: "feed:😀".into(),
            episode_id: "episode-7".into(),
        };
        let encoded = request.encode();
        assert_eq!(encoded, "7:feed:😀episode-7");
        assert_eq!(PodcastPlayRequest::decode(&encoded), Some(request));
        assert_eq!(PodcastPlayRequest::decode("0:episode"), None);
        assert_eq!(PodcastPlayRequest::decode("x:feedepisode"), None);
        assert_eq!(PodcastPlayRequest::decode("5:feed"), None);
    }
}
