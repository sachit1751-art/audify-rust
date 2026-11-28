use std::cmp::Ordering;

/// A timestamped lyric line. `start_ms` is the source timestamp before user offset is applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyricLine {
    pub start_ms: u64,
    pub text: String,
    pub words: Vec<LyricWord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyricWord {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// Synchronized lyrics with a user-adjustable offset and playback-rate correction.
/// Positive offset delays the displayed lyric; negative offset advances it.
#[derive(Clone, Debug, Default)]
pub struct LyricsTimeline {
    lines: Vec<LyricLine>,
    offset_ms: i64,
    speed_percent: i16,
}

impl LyricsTimeline {
    pub fn new(mut lines: Vec<LyricLine>) -> Self {
        lines.sort_by_key(|line| line.start_ms);
        Self {
            lines,
            offset_ms: 0,
            speed_percent: 100,
        }
    }

    pub fn lines(&self) -> &[LyricLine] {
        &self.lines
    }
    pub fn offset_ms(&self) -> i64 {
        self.offset_ms
    }
    pub fn speed_percent(&self) -> i16 {
        self.speed_percent
    }

    pub fn set_offset_ms(&mut self, offset_ms: i64) {
        self.offset_ms = offset_ms;
    }

    /// Accepts 50–150% to avoid accidental extreme synchronization settings.
    pub fn set_speed_percent(&mut self, speed_percent: i16) -> bool {
        if !(50..=150).contains(&speed_percent) {
            return false;
        }
        self.speed_percent = speed_percent;
        true
    }

    /// Returns the active line index. `None` means playback is before the first line.
    pub fn active_line_index(&self, playback_ms: u64) -> Option<usize> {
        if self.lines.is_empty() {
            return None;
        }
        let scaled = (playback_ms as f64 * 100.0 / self.speed_percent as f64).round() as i128;
        let source_time = scaled - self.offset_ms as i128;
        if source_time < 0 {
            return None;
        }
        let source_time = source_time.min(u64::MAX as i128) as u64;
        match self.lines.binary_search_by(|line| {
            if line.start_ms <= source_time {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }) {
            Ok(index) => Some(index),
            Err(0) => None,
            Err(index) => Some(index - 1),
        }
    }

    pub fn active_line(&self, playback_ms: u64) -> Option<&LyricLine> {
        self.active_line_index(playback_ms)
            .and_then(|index| self.lines.get(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeline() -> LyricsTimeline {
        LyricsTimeline::new(vec![
            LyricLine {
                start_ms: 2_000,
                text: "second".into(),
                words: vec![],
            },
            LyricLine {
                start_ms: 1_000,
                text: "first".into(),
                words: vec![],
            },
        ])
    }

    #[test]
    fn sorts_lines_and_selects_latest_started_line() {
        let lyrics = timeline();
        assert_eq!(lyrics.active_line(999), None);
        assert_eq!(lyrics.active_line(1_500).unwrap().text, "first");
        assert_eq!(lyrics.active_line(2_500).unwrap().text, "second");
    }

    #[test]
    fn positive_offset_delays_and_negative_offset_advances_lyrics() {
        let mut lyrics = timeline();
        lyrics.set_offset_ms(500);
        assert_eq!(lyrics.active_line(1_400), None);
        assert_eq!(lyrics.active_line(1_500).unwrap().text, "first");
        lyrics.set_offset_ms(-500);
        assert_eq!(lyrics.active_line(500).unwrap().text, "first");
    }

    #[test]
    fn speed_adjustment_is_bounded() {
        let mut lyrics = timeline();
        assert!(!lyrics.set_speed_percent(0));
        assert!(!lyrics.set_speed_percent(151));
        assert!(lyrics.set_speed_percent(110));
        assert_eq!(lyrics.speed_percent(), 110);
    }
}
