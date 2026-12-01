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

/// A black run that ends this close to the end of the file is the credits
/// roll running out the episode, not an act break.
pub const CREDITS_ROLL_END_SLACK_MS: u64 = 30_000;

/// A black run at least this long is a credits card, not an act-break fade.
/// Ad-supported shows fade to black for a second or two at every act break.
pub const CREDITS_ROLL_MIN_MS: u64 = 10_000;

/// A silence ending this close to the file end is the trailing hush after
/// the credits, not the gap before them.
const TRAILING_SILENCE_SLACK_MS: u64 = 5_000;

/// Choose a credits start from the tail analysis.
///
/// Order of trust:
/// 1. Chromaprint: the same credits music across a season.
/// 2. A long black run that lasts until the file ends: the credits roll.
/// 3. Any other long black run (a credits card before a post-credits scene).
/// 4. The *latest* short black fade, then the latest silence gap.
///
/// Ad-supported shows fade to black at every act break, and the last act
/// break often sits inside the trusted end window. Short fades are
/// ambiguous, so the picker errs late: popping Up next a little late is
/// the old end-of-file behavior, popping it minutes early interrupts the
/// episode. Anything outside the sanity window is dropped.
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
    let black_runs: Vec<&TailInterval> = black
        .iter()
        .filter(|interval| interval.end_ms.saturating_sub(interval.start_ms) >= 1_000)
        .filter(|interval| credits_start_accepted(interval.start_ms, duration_ms))
        .collect();
    let is_long = |interval: &TailInterval| {
        interval.end_ms.saturating_sub(interval.start_ms) >= CREDITS_ROLL_MIN_MS
    };
    let runs_to_end = |interval: &TailInterval| {
        interval.end_ms.saturating_add(CREDITS_ROLL_END_SLACK_MS) >= duration_ms
    };
    let credits_roll = black_runs
        .iter()
        .filter(|interval| is_long(interval) && runs_to_end(interval))
        .map(|interval| interval.start_ms)
        .min();
    let credits_card = black_runs
        .iter()
        .filter(|interval| is_long(interval))
        .map(|interval| interval.start_ms)
        .min();
    let last_fade = black_runs.iter().map(|interval| interval.start_ms).max();
    if let Some(start) = credits_roll.or(credits_card).or(last_fade) {
        return Some((start, CreditsMethod::BlackDetect));
    }
    silence
        .iter()
        .filter(|interval| interval.end_ms.saturating_sub(interval.start_ms) >= 400)
        .filter(|interval| {
            interval.end_ms.saturating_add(TRAILING_SILENCE_SLACK_MS) < duration_ms
        })
        .filter_map(|interval| {
            if credits_start_accepted(interval.end_ms, duration_ms) {
                Some(interval.end_ms)
            } else if credits_start_accepted(interval.start_ms, duration_ms) {
                Some(interval.start_ms)
            } else {
                None
            }
        })
        .max()
        .map(|start| (start, CreditsMethod::SilenceDetect))
}

/// Black runs from ffmpeg's `blackdetect` log.
///
/// ffmpeg's stderr also carries text taken from the media file: the input
/// path, container and stream tags, chapter titles. Only lines printed by
/// the `blackdetect` filter itself count (see [`filter_log_payload`]), so a
/// tag such as `title=black_start:1 black_end:9` cannot plant a credits
/// marker.
pub fn parse_blackdetect(stderr: &str, offset_ms: u64) -> Vec<TailInterval> {
    let mut intervals = Vec::new();
    for line in stderr.lines() {
        let Some(payload) = filter_log_payload(line, "blackdetect") else {
            continue;
        };
        let mut fields = payload.split_whitespace();
        let start = field_seconds(fields.next(), "black_start:");
        let end = field_seconds(fields.next(), "black_end:");
        if let (Some(start), Some(end)) = (start, end) {
            push_interval(&mut intervals, offset_ms, start, end);
        }
    }
    intervals
}

/// Silent runs from ffmpeg's `silencedetect` log. Like
/// [`parse_blackdetect`], only the filter's own lines are read.
pub fn parse_silencedetect(stderr: &str, offset_ms: u64) -> Vec<TailInterval> {
    let mut intervals = Vec::new();
    let mut open: Option<f64> = None;
    for line in stderr.lines() {
        let Some(payload) = filter_log_payload(line, "silencedetect") else {
            continue;
        };
        if let Some(rest) = payload.strip_prefix("silence_start:") {
            open = leading_seconds(rest);
        } else if let Some(rest) = payload.strip_prefix("silence_end:") {
            if let (Some(start), Some(end)) = (open.take(), leading_seconds(rest)) {
                push_interval(&mut intervals, offset_ms, start, end);
            }
        }
    }
    intervals
}

/// The message part of a line logged by the named ffmpeg filter, or `None`
/// for any other line.
///
/// ffmpeg starts every line a filter logs with `[<instance> @ <address>] `,
/// where the instance is the filter name (`blackdetect`) or, for filters
/// parsed from `-vf`/`-af`, `Parsed_<filter>_<index>`, and the address is
/// the filter context pointer (`0x…` on most platforms, bare hex on
/// Windows). Lines ffmpeg copies from the media — the `Input #0 … from
/// '<path>'` header and the indented `Metadata:` / chapter dump — never
/// start with that prefix.
fn filter_log_payload<'a>(line: &'a str, filter: &str) -> Option<&'a str> {
    let rest = line.strip_prefix('[')?;
    let (instance, rest) = rest.split_once(" @ ")?;
    let is_filter = instance == filter
        || instance
            .strip_prefix("Parsed_")
            .and_then(|parsed| parsed.strip_prefix(filter))
            .and_then(|parsed| parsed.strip_prefix('_'))
            .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()));
    if !is_filter {
        return None;
    }
    let (address, payload) = rest.split_once("] ")?;
    let hex = address.strip_prefix("0x").unwrap_or(address);
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(payload)
}

/// `black_start:12.5` → 12.5 when `field` is exactly `key` plus a number.
fn field_seconds(field: Option<&str>, key: &str) -> Option<f64> {
    field?.strip_prefix(key)?.parse::<f64>().ok()
}

/// The number at the start of `rest` (`" 2.5 | silence_duration: 1.5"`).
fn leading_seconds(rest: &str) -> Option<f64> {
    rest.split(|character: char| character.is_whitespace() || character == '|')
        .find(|token| !token.is_empty())?
        .parse::<f64>()
        .ok()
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
    fn act_break_fade_inside_the_window_loses_to_the_credits_roll() {
        // 45-minute drama: 1.2 s act-break fade at 37:30, credits over
        // black from 43:20 to the end.
        let duration = 45 * 60 * 1000;
        let act_break = (37 * 60 + 30) * 1000;
        let credits_start = (43 * 60 + 20) * 1000;
        let black = [
            TailInterval {
                start_ms: act_break,
                end_ms: act_break + 1_200,
            },
            TailInterval {
                start_ms: credits_start,
                end_ms: duration - 40,
            },
        ];
        assert_eq!(
            pick_credits_start(duration, &black, &[], None),
            Some((credits_start, CreditsMethod::BlackDetect))
        );
        // Only short fades: the later one wins, so Up next errs late.
        let fades = [
            TailInterval {
                start_ms: act_break,
                end_ms: act_break + 1_200,
            },
            TailInterval {
                start_ms: credits_start,
                end_ms: credits_start + 1_500,
            },
        ];
        assert_eq!(
            pick_credits_start(duration, &fades, &[], None),
            Some((credits_start, CreditsMethod::BlackDetect))
        );
        // Act-break silence then the gap before the theme; trailing hush
        // at the very end is ignored.
        let silence = [
            TailInterval {
                start_ms: act_break,
                end_ms: act_break + 800,
            },
            TailInterval {
                start_ms: credits_start - 600,
                end_ms: credits_start,
            },
            TailInterval {
                start_ms: duration - 2_000,
                end_ms: duration - 100,
            },
        ];
        assert_eq!(
            pick_credits_start(duration, &[], &silence, None),
            Some((credits_start, CreditsMethod::SilenceDetect))
        );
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

    /// ffmpeg 9 stderr for a file whose name, container tags, and stream
    /// tags all spell out fake detections. Only the three filter lines near
    /// the end are real.
    const TAGGED_TAIL_LOG: &str = "\
Input #0, matroska,webm, from '/media/Show/black_start:3 black_end:7.mkv':
  Metadata:
    title           : black_start:1.5 black_end:9.5 black_duration:8
    DESCRIPTION     : silence_end: 4.0 | silence_duration: 2.0
    COMMENT         : silence_start: 2.0
                    : [Parsed_blackdetect_0 @ 0x1] black_start:4 black_end:8
  Duration: 00:00:30.02, start: 0.000000, bitrate: 49 kb/s
  Chapters:
    Chapter #0:0: start 0.000000, end 30.000000
      Metadata:
        title           : silence_start: 5.0
  Stream #0:0: Video: h264 (High), yuv420p(tv, progressive), 160x90, 25 fps
    Metadata:
      black_start:6 black_end: 9
Stream mapping:
  Stream #0:0 -> #0:0 (h264 (native) -> wrapped_avframe (native))
Output #0, null, to 'pipe:':
  Metadata:
    title           : black_start:1.5 black_end:9.5 black_duration:8
    COMMENT         : silence_start: 2.0
[matroska,webm @ 0x781d04a000] Unknown entry black_start:2 black_end:9
[Parsed_silencedetect_0 @ 0x781d04e100] silence_start: 18.000544
[Parsed_silencedetect_0 @ 0x781d04e100] silence_end: 30.000181 | silence_duration: 11.999637
[Parsed_blackdetect_0 @ 0x781d04f0c0] black_start:20 black_end:29.96 black_duration:9.96
[out#0/null @ 0x781d04c300] video:311KiB audio:2584KiB subtitle:0KiB
";

    #[test]
    fn media_tags_and_file_names_cannot_plant_detections() {
        let offset = 1_000_000;
        assert_eq!(
            parse_blackdetect(TAGGED_TAIL_LOG, offset),
            vec![TailInterval {
                start_ms: offset + 20_000,
                end_ms: offset + 29_960,
            }]
        );
        assert_eq!(
            parse_silencedetect(TAGGED_TAIL_LOG, offset),
            vec![TailInterval {
                start_ms: offset + 18_001,
                end_ms: offset + 30_000,
            }]
        );
    }

    #[test]
    fn only_the_detect_filters_own_prefix_is_trusted() {
        // Windows builds print the context pointer without `0x`.
        let windows = "[Parsed_blackdetect_0 @ 000001c3a7d4e9c0] black_start:1 black_end:2 black_duration:1\n";
        assert_eq!(
            parse_blackdetect(windows, 0),
            vec![TailInterval {
                start_ms: 1_000,
                end_ms: 2_000,
            }]
        );
        for forged in [
            "  [blackdetect @ 0x1] black_start:1 black_end:2",
            "[blackdetect_x @ 0x1] black_start:1 black_end:2",
            "[Parsed_blackdetect_ @ 0x1] black_start:1 black_end:2",
            "[Parsed_blackdetect_0x @ 0x1] black_start:1 black_end:2",
            "[Parsed_blackdetect_0 @ title] black_start:1 black_end:2",
            "[Parsed_blackdetect_0 @ 0x1]black_start:1 black_end:2",
            "[Parsed_blackdetect_0 @ 0x1] note black_start:1 black_end:2",
            "[Parsed_silencedetect_0 @ 0x1] black_start:1 black_end:2",
            "[Parsed_blackdetect_0 @ 0x1] black_start:inf black_end:2",
        ] {
            assert!(parse_blackdetect(forged, 0).is_empty(), "{forged}");
        }
        let forged_silence = "\
[Parsed_blackdetect_0 @ 0x1] silence_start: 1.0
[Parsed_silencedetect_0 @ 0x2] silence_end: 2.0 | silence_duration: 1.0
    [silencedetect @ 0x2] silence_start: 3.0
[silencedetect @ 0x2] silence_end: 4.0 | silence_duration: 1.0
";
        assert!(parse_silencedetect(forged_silence, 0).is_empty());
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
