/// A half-open playback interval. The playhead is skipped when it enters
/// `[start_ms, end_ms)`, so the end boundary is never skipped twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkipSegment {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl SkipSegment {
    pub fn is_valid(self) -> bool {
        self.end_ms > self.start_ms
    }
}

/// Sorts ranges, removes invalid entries, and merges overlapping or adjacent
/// intervals so playback performs at most one seek for a continuous region.
pub fn normalize_skip_segments(segments: &[SkipSegment]) -> Vec<SkipSegment> {
    let mut sorted = segments
        .iter()
        .copied()
        .filter(|segment| segment.is_valid())
        .collect::<Vec<_>>();
    sorted.sort_by_key(|segment| segment.start_ms);

    let mut normalized: Vec<SkipSegment> = Vec::with_capacity(sorted.len());
    for segment in sorted {
        if let Some(previous) = normalized.last_mut()
            && segment.start_ms <= previous.end_ms
        {
            previous.end_ms = previous.end_ms.max(segment.end_ms);
        } else {
            normalized.push(segment);
        }
    }
    normalized
}

/// Returns the first configured range containing the playhead. A range is
/// ignored when it extends beyond a known track duration.
pub fn active_skip_segment(
    segments: &[SkipSegment],
    position_ms: u64,
    duration_ms: Option<u64>,
) -> Option<SkipSegment> {
    segments.iter().copied().find(|segment| {
        segment.is_valid()
            && position_ms >= segment.start_ms
            && position_ms < segment.end_ms
            && duration_ms.is_none_or(|duration| segment.end_ms <= duration)
    })
}

/// Parses `m:ss`, `h:mm:ss`, and fractional seconds (for example `1:02:03.5`).
/// Ambiguous, negative, non-finite, and overflowing values are rejected.
pub fn parse_skip_timestamp(value: &str) -> Option<u64> {
    let parts = value.trim().split(':').collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|part| part.is_empty() || part.len() > 9)
    {
        return None;
    }
    let seconds = parts.last()?.parse::<f64>().ok()?;
    if !seconds.is_finite() || !(0.0..60.0).contains(&seconds) {
        return None;
    }
    let leading = parts[..parts.len() - 1]
        .iter()
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()
        })
        .collect::<Option<Vec<_>>>()?;
    if leading.iter().skip(1).any(|value| *value >= 60) {
        return None;
    }
    let whole_seconds = match leading.as_slice() {
        [minutes] => (*minutes as f64) * 60.0 + seconds,
        [hours, minutes] => (*hours as f64) * 3600.0 + (*minutes as f64) * 60.0 + seconds,
        _ => return None,
    };
    let milliseconds = (whole_seconds * 1000.0).round();
    (milliseconds.is_finite() && milliseconds <= u64::MAX as f64).then_some(milliseconds as u64)
}

/// Maximum number of independent skip ranges accepted for one track.
pub const MAX_SKIP_SEGMENTS_PER_TRACK: usize = 25;

pub fn format_skip_timestamp(position_ms: u64) -> String {
    let total_seconds = position_ms / 1000;
    let minutes = total_seconds / 60;
    let seconds = total_seconds % 60;
    if minutes >= 60 {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds)
    } else {
        format!("{:02}:{:02}", minutes, seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minute_hour_and_fractional_timestamps() {
        assert_eq!(parse_skip_timestamp("1:17"), Some(77_000));
        assert_eq!(parse_skip_timestamp("1:02:03.5"), Some(3_723_500));
        assert_eq!(parse_skip_timestamp("1:02:03.125"), Some(3_723_125));
    }

    #[test]
    fn rejects_ambiguous_negative_and_overflowing_timestamps() {
        for value in ["", "1", "1:60", "1:2:60", "-1:20", "1:2:3:4", "NaN", "inf"] {
            assert_eq!(parse_skip_timestamp(value), None, "accepted {value:?}");
        }
    }

    #[test]
    fn formats_minutes_and_hours_without_losing_hour_precision() {
        assert_eq!(format_skip_timestamp(4_000), "00:04");
        assert_eq!(format_skip_timestamp(77_900), "01:17");
        assert_eq!(format_skip_timestamp(3_723_000), "1:02:03");
    }

    #[test]
    fn normalization_merges_overlaps_and_adjacent_ranges() {
        assert_eq!(
            normalize_skip_segments(&[
                SkipSegment {
                    start_ms: 30_000,
                    end_ms: 50_000
                },
                SkipSegment {
                    start_ms: 10_000,
                    end_ms: 30_000
                },
                SkipSegment {
                    start_ms: 80_000,
                    end_ms: 90_000
                },
                SkipSegment {
                    start_ms: 40_000,
                    end_ms: 20_000
                },
            ]),
            vec![
                SkipSegment {
                    start_ms: 10_000,
                    end_ms: 50_000
                },
                SkipSegment {
                    start_ms: 80_000,
                    end_ms: 90_000
                },
            ]
        );
    }

    #[test]
    fn active_range_has_inclusive_start_exclusive_end_and_checks_duration() {
        let ranges = [SkipSegment {
            start_ms: 77_000,
            end_ms: 112_000,
        }];
        assert_eq!(active_skip_segment(&ranges, 76_999, Some(180_000)), None);
        assert_eq!(
            active_skip_segment(&ranges, 77_000, Some(180_000)),
            Some(ranges[0])
        );
        assert_eq!(
            active_skip_segment(&ranges, 111_999, Some(180_000)),
            Some(ranges[0])
        );
        assert_eq!(active_skip_segment(&ranges, 112_000, Some(180_000)), None);
        assert_eq!(active_skip_segment(&ranges, 90_000, Some(100_000)), None);
    }
}
