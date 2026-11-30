//! Local end-credits detection and the shared sanity window used when a
//! credits marker is allowed to pop "Up next".
//!
//! TheIntroDB often publishes credits as open-ended (`end_ms: null` = runs
//! to the end of the file). Clients treat that as a real credits start, but
//! only inside this window, so a bad community timestamp cannot interrupt
//! the middle of an episode. Locally detected markers fill the gap when
//! TheIntroDB has no credits segment; they never replace one that exists.
//!
//! Keep the window in sync with the Fire TV and Roku players:
//! `CREDITS_TAIL_WINDOW_MS` (10 minutes) and the 50% runtime floor.

use swarm_core::peer::{SkipSegment, SkipSegmentKind};

/// How close to the end a credits start must fall. Markers earlier than this
/// (or before the halfway point) are ignored and playback falls through to
/// the natural end of the file.
pub const CREDITS_TAIL_WINDOW_MS: u64 = 10 * 60 * 1000;

/// fpcalc's default raw fingerprint emits one integer about this often.
/// 125 ms is close enough that a multi-second agreement still lands inside
/// the credits-start tolerance.
pub const CHROMAPRINT_ITEM_MS: u64 = 125;

/// A local marker and a known-good TheIntroDB marker "agree" inside this.
pub const CREDITS_AGREEMENT_MS: u64 = 15_000;

pub const DETECTOR_VERSION: i64 = 1;

/// A black or silent run found in the tail of an episode. Times are absolute
/// media milliseconds, not relative to the analyzed slice.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TailInterval {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreditsMethod {
    Chromaprint,
    BlackDetect,
    SilenceDetect,
}

impl CreditsMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chromaprint => "chromaprint",
            Self::BlackDetect => "blackdetect",
            Self::SilenceDetect => "silencedetect",
        }
    }
}

pub fn duration_millis(seconds: f64) -> Option<u64> {
    (seconds.is_finite() && seconds > 0.0).then(|| (seconds * 1000.0).round() as u64)
}

/// Earliest media time at which a credits start is trusted.
/// `None` when the duration is unknown — callers must wait for end-of-file.
pub fn credits_window_start_ms(duration_ms: u64) -> Option<u64> {
    if duration_ms == 0 {
        return None;
    }
    let half = duration_ms / 2;
    let tail = duration_ms.saturating_sub(CREDITS_TAIL_WINDOW_MS);
    Some(half.max(tail))
}

/// `start_ms` is inside the media and inside the credits window.
pub fn credits_start_accepted(start_ms: u64, duration_ms: u64) -> bool {
    let Some(earliest) = credits_window_start_ms(duration_ms) else {
        return false;
    };
    start_ms < duration_ms && start_ms >= earliest
}

/// TheIntroDB published a credits marker the player can use. Open-ended
/// markers (`end_ms == None`) count: they run to the end of the file.
pub fn has_usable_credits(segments: &[SkipSegment]) -> bool {
    segments
        .iter()
        .any(|segment| segment.kind == SkipSegmentKind::Credits && segment.start_ms.is_some())
}

pub fn credits_agree(local_start_ms: u64, reference_start_ms: u64) -> bool {
    local_start_ms.abs_diff(reference_start_ms) <= CREDITS_AGREEMENT_MS
}

/// TheIntroDB segments win whenever they already contain credits. A local
/// marker is appended only when it passes [`credits_start_accepted`].
pub fn merge_skip_segments(
    introdb: Vec<SkipSegment>,
    local_credits: Option<SkipSegment>,
    duration_ms: Option<u64>,
) -> Vec<SkipSegment> {
    if has_usable_credits(&introdb) {
        return introdb;
    }
    let Some(local) = local_credits else {
        return introdb;
    };
    if local.kind != SkipSegmentKind::Credits {
        return introdb;
    }
    let (Some(start), Some(duration_ms)) = (local.start_ms, duration_ms) else {
        return introdb;
    };
    if !credits_start_accepted(start, duration_ms) {
        return introdb;
    }
    let mut merged = introdb;
    merged.push(local);
    merged
}

/// Choose a credits start from the tail analysis. Chromaprint (the same
/// credits music across a season) wins over a black run, which wins over
/// silence. Anything outside the sanity window is dropped.
pub fn pick_credits_start(
    duration_ms: u64,
    black: &[TailInterval],
    silence: &[TailInterval],
    chromaprint_start_ms: Option<u64>,
) -> Option<(u64, CreditsMethod)> {
    if let Some(start) = chromaprint_start_ms {
        if credits_start_accepted(start, duration_ms) {
            return Some((start, CreditsMethod::Chromaprint));
        }
    }
    let mut black_starts: Vec<u64> = black
        .iter()
        .filter(|interval| interval.end_ms.saturating_sub(interval.start_ms) >= 1_000)
        .map(|interval| interval.start_ms)
        .filter(|start| credits_start_accepted(*start, duration_ms))
        .collect();
    black_starts.sort_unstable();
    if let Some(start) = black_starts.first().copied() {
        return Some((start, CreditsMethod::BlackDetect));
    }
    let mut silence_starts: Vec<u64> = silence
        .iter()
        .filter(|interval| interval.end_ms.saturating_sub(interval.start_ms) >= 400)
        .filter_map(|interval| {
            if credits_start_accepted(interval.end_ms, duration_ms) {
                Some(interval.end_ms)
            } else if credits_start_accepted(interval.start_ms, duration_ms) {
                Some(interval.start_ms)
            } else {
                None
            }
        })
        .collect();
    silence_starts.sort_unstable();
    silence_starts
        .first()
        .copied()
        .map(|start| (start, CreditsMethod::SilenceDetect))
}

pub fn parse_blackdetect(stderr: &str, offset_ms: u64) -> Vec<TailInterval> {
    let mut intervals = Vec::new();
    for line in stderr.lines() {
        if !line.contains("black_start") {
            continue;
        }
        let Some(start) = capture_seconds(line, "black_start:") else {
            continue;
        };
        let Some(end) = capture_seconds(line, "black_end:") else {
            continue;
        };
        push_interval(&mut intervals, offset_ms, start, end);
    }
    intervals
}

pub fn parse_silencedetect(stderr: &str, offset_ms: u64) -> Vec<TailInterval> {
    let mut intervals = Vec::new();
    let mut open: Option<f64> = None;
    for line in stderr.lines() {
        if let Some(start) = capture_seconds(line, "silence_start:") {
            open = Some(start);
        }
        if let Some(end) = capture_seconds(line, "silence_end:") {
            if let Some(start) = open.take() {
                push_interval(&mut intervals, offset_ms, start, end);
            }
        }
    }
    intervals
}

fn push_interval(intervals: &mut Vec<TailInterval>, offset_ms: u64, start_secs: f64, end_secs: f64) {
    if !start_secs.is_finite() || !end_secs.is_finite() || end_secs <= start_secs {
        return;
    }
    let start_ms = offset_ms.saturating_add((start_secs * 1_000.0).round().max(0.0) as u64);
    let end_ms = offset_ms.saturating_add((end_secs * 1_000.0).round().max(0.0) as u64);
    if end_ms > start_ms {
        intervals.push(TailInterval { start_ms, end_ms });
    }
}

fn capture_seconds(line: &str, key: &str) -> Option<f64> {
    let index = line.find(key)?;
    let rest = line[index + key.len()..].trim_start();
    let token = rest
        .split(|character: char| character.is_whitespace() || character == '|')
        .find(|token| !token.is_empty())?;
    token.parse::<f64>().ok()
}

pub fn parse_fpcalc_raw(text: &str) -> Option<Vec<u32>> {
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("FINGERPRINT=") else {
            continue;
        };
        let values: Vec<u32> = rest
            .split(',')
            .filter_map(|part| part.trim().parse::<u32>().ok())
            .take(8_000)
            .collect();
        if values.is_empty() {
            return None;
        }
        return Some(values);
    }
    None
}

/// How long before the end of two tail fingerprints the audio starts
/// agreeing. Credits themes repeat, so a long matching suffix is the
/// credits bed. `None` when the tails don't share one.
///
/// The boundary is the longest suffix whose running bit-agreement stays at
/// its peak above a 75% line. A plain average would keep stretching a perfect
/// tail across earlier mismatches (100 identical items still "average" 75%
/// after 33 unrelated ones).
pub fn shared_credits_offset_from_end_ms(left: &[u32], right: &[u32]) -> Option<u64> {
    let comparable = left.len().min(right.len());
    const MIN_ITEMS: usize = 64;
    /// 75% of the 32 bits in one chromaprint item.
    const AGREE_LINE: i64 = 24;
    if comparable < MIN_ITEMS {
        return None;
    }
    let mut running: i64 = 0;
    let mut best_score: i64 = i64::MIN;
    let mut best_len = 0usize;
    for index in 0..comparable {
        let left_value = left[left.len() - 1 - index];
        let right_value = right[right.len() - 1 - index];
        let agree = i64::from(32 - (left_value ^ right_value).count_ones());
        running += agree - AGREE_LINE;
        if running >= best_score {
            best_score = running;
            best_len = index + 1;
        }
    }
    if best_len < MIN_ITEMS || best_score < 0 {
        return None;
    }
    Some(best_len as u64 * CHROMAPRINT_ITEM_MS)
}

/// Median credits start when season-mates agree within 3 seconds.
pub fn consensus_credits_start_ms(duration_ms: u64, offsets_from_end_ms: &[u64]) -> Option<u64> {
    let mut starts: Vec<u64> = offsets_from_end_ms
        .iter()
        .filter_map(|offset| {
            let start = duration_ms.saturating_sub(*offset);
            credits_start_accepted(start, duration_ms).then_some(start)
        })
        .collect();
    if starts.is_empty() {
        return None;
    }
    starts.sort_unstable();
    let spread = starts.last().copied().unwrap_or(0) - starts.first().copied().unwrap_or(0);
    if spread > 3_000 {
        return None;
    }
    Some(starts[starts.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credits(start_ms: u64, end_ms: Option<u64>) -> SkipSegment {
        SkipSegment {
            kind: SkipSegmentKind::Credits,
            start_ms: Some(start_ms),
            end_ms,
        }
    }

    #[test]
    fn loki_open_ended_credits_fall_inside_the_window() {
        // Loki S1E1: credits at 48:22 of a 52:00 episode, open-ended.
        let duration = 3_120_000;
        let start = 2_902_042;
        assert!(credits_start_accepted(start, duration));
        assert!(!credits_start_accepted(duration, duration));
        assert!(!credits_start_accepted(duration + 1, duration));
        // 40 minutes before the end of an hour-long episode.
        let hour = 3_600_000;
        assert!(!credits_start_accepted(20 * 60 * 1000, hour));
        assert!(credits_start_accepted(hour - 5 * 60 * 1000, hour));
    }

    #[test]
    fn short_episode_still_requires_the_second_half() {
        // 15 minutes: last 10 minutes starts at 5:00, but 50% is 7:30.
        let duration = 15 * 60 * 1000;
        assert!(!credits_start_accepted(6 * 60 * 1000, duration));
        assert!(credits_start_accepted(8 * 60 * 1000, duration));
        assert!(credits_window_start_ms(0).is_none());
    }

    #[test]
    fn usable_credits_include_open_ended_markers() {
        assert!(has_usable_credits(&[credits(2_902_042, None)]));
        assert!(!has_usable_credits(&[SkipSegment {
            kind: SkipSegmentKind::Intro,
            start_ms: Some(0),
            end_ms: Some(90_000),
        }]));
        assert!(!has_usable_credits(&[]));
        assert!(!has_usable_credits(&[SkipSegment {
            kind: SkipSegmentKind::Credits,
            start_ms: None,
            end_ms: None,
        }]));
    }

    #[test]
    fn introdb_credits_win_and_local_fills_only_a_guarded_gap() {
        let intro = SkipSegment {
            kind: SkipSegmentKind::Intro,
            start_ms: Some(0),
            end_ms: Some(30_000),
        };
        let introdb_credits = credits(2_800_000, None);
        let local = credits(2_900_000, None);
        let duration = Some(3_120_000);
        assert_eq!(
            merge_skip_segments(vec![intro.clone(), introdb_credits.clone()], Some(local.clone()), duration),
            vec![intro.clone(), introdb_credits]
        );
        assert_eq!(
            merge_skip_segments(vec![intro.clone()], Some(local.clone()), duration),
            vec![intro, local]
        );
        let too_early = credits(60_000, None);
        assert!(merge_skip_segments(Vec::new(), Some(too_early), duration).is_empty());
        assert!(merge_skip_segments(Vec::new(), Some(credits(2_900_000, None)), None).is_empty());
    }

    #[test]
    fn loki_black_roll_is_the_credits_start() {
        let duration = 3_120_000;
        let black = [TailInterval {
            start_ms: 2_902_042,
            end_ms: 3_100_000,
        }];
        let (start, method) = pick_credits_start(duration, &black, &[], None).unwrap();
        assert_eq!(start, 2_902_042);
        assert_eq!(method, CreditsMethod::BlackDetect);
        assert!(credits_agree(start, 2_902_042));
    }

    #[test]
    fn seinfeld_style_silence_before_the_theme_is_accepted() {
        let duration = 23 * 60 * 1000;
        let theme = duration - 90_000;
        let silence = [TailInterval {
            start_ms: theme - 800,
            end_ms: theme,
        }];
        let (start, method) = pick_credits_start(duration, &[], &silence, None).unwrap();
        assert_eq!((start, method), (theme, CreditsMethod::SilenceDetect));
        assert!(credits_agree(start, theme));
    }

    #[test]
    fn south_park_style_repeated_theme_prefers_chromaprint() {
        let duration = 22 * 60 * 1000;
        let theme = duration - 70_000;
        let early_black = [TailInterval {
            start_ms: duration - 9 * 60 * 1000,
            end_ms: duration - 8 * 60 * 1000,
        }];
        let (start, method) =
            pick_credits_start(duration, &early_black, &[], Some(theme)).unwrap();
        assert_eq!((start, method), (theme, CreditsMethod::Chromaprint));
    }

    #[test]
    fn mid_episode_and_past_the_end_markers_are_ignored() {
        let duration = 60 * 60 * 1000;
        let black = [TailInterval {
            start_ms: 20 * 60 * 1000,
            end_ms: 21 * 60 * 1000,
        }];
        assert!(pick_credits_start(duration, &black, &[], None).is_none());
        assert!(pick_credits_start(duration, &[], &[], Some(duration + 5_000)).is_none());
        assert!(pick_credits_start(0, &black, &[], Some(1_000)).is_none());
    }

    #[test]
    fn ffmpeg_tail_logs_are_shifted_by_the_seek_offset() {
        let stderr = "\
[blackdetect @ 0x1] black_start:12.5 black_end:40.25 black_duration:27.75
[silencedetect @ 0x2] silence_start: 1.0
[silencedetect @ 0x2] silence_end: 2.5 | silence_duration: 1.5
";
        let offset = 2_520_000;
        assert_eq!(
            parse_blackdetect(stderr, offset),
            vec![TailInterval {
                start_ms: offset + 12_500,
                end_ms: offset + 40_250,
            }]
        );
        assert_eq!(
            parse_silencedetect(stderr, offset),
            vec![TailInterval {
                start_ms: offset + 1_000,
                end_ms: offset + 2_500,
            }]
        );
    }

    #[test]
    fn repeated_tail_fingerprints_share_a_credits_suffix() {
        let mut left = vec![0u32; 200];
        let mut right = vec![u32::MAX; 200];
        for index in 100..200 {
            left[index] = 0x00FF_00FF;
            right[index] = 0x00FF_00FF;
        }
        let offset = shared_credits_offset_from_end_ms(&left, &right).unwrap();
        assert_eq!(offset, 100 * CHROMAPRINT_ITEM_MS);
        let duration = 3_120_000;
        let start = consensus_credits_start_ms(duration, &[offset, offset + 500]).unwrap();
        assert_eq!(start, duration - offset);
        assert!(consensus_credits_start_ms(duration, &[offset, offset + 20_000]).is_none());
    }

    #[test]
    fn fpcalc_raw_fingerprint_parses() {
        let text = "DURATION=600\nFINGERPRINT=1,2,3,4\n";
        assert_eq!(parse_fpcalc_raw(text), Some(vec![1, 2, 3, 4]));
        assert_eq!(parse_fpcalc_raw("nope"), None);
    }
}
