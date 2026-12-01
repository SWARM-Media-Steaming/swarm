//! Adversarial UAT for issue #536, part 4 (local credits detection).
//!
//! Issue acceptance: "Episodes with no TheIntroDB credits data (e.g. Law &
//! Order SVU) get a locally detected credits marker and offer Up next when
//! credits start."
//!
//! The detector reads the last ten minutes of an episode with ffmpeg
//! `blackdetect`/`silencedetect`, then `pick_credits_start` chooses the
//! marker that the catalog publishes and both TV clients pop Up next on.
//! Ad-supported shows (SVU, Parks and Recreation, House, Lost, ...) keep a
//! short fade to black at every act break. In a 22-minute sitcom the act
//! break before the closing tag, and in a 45-minute drama the last act
//! break, sit inside the same trusted end window as the credits, so the
//! sanity guard cannot reject them. The credits themselves are the black
//! run that lasts until the file ends.
//!
//! These fixtures feed `pick_credits_start` exactly what the worker feeds
//! it: the ffmpeg stderr of the tail slice, parsed with the tail's start
//! offset (`apps/server/src/credits_detect.rs` `process_job`). The marker
//! must land where the credits start (within the implementation's own
//! 15-second TheIntroDB agreement tolerance), not on the earlier act-break
//! fade, which would pop Up next minutes before the credits.

use swarm_media::credits::{
    credits_start_accepted, parse_blackdetect, pick_credits_start, CREDITS_AGREEMENT_MS,
};

const TAIL_WINDOW_MS: u64 = 10 * 60 * 1000;

/// One `blackdetect` line as ffmpeg prints it. Times are seconds relative
/// to the analyzed tail slice, because the worker seeks with `-ss` before
/// `-i`.
fn black_line(start_s: f64, end_s: f64) -> String {
    format!(
        "[blackdetect @ 0x600001a2c000] black_start:{start_s} black_end:{end_s} black_duration:{:.3}\n",
        end_s - start_s
    )
}

/// The worker's tail slice: the last ten minutes, or the whole file if it
/// is shorter.
fn tail_start_ms(duration_ms: u64) -> u64 {
    duration_ms.saturating_sub(duration_ms.min(TAIL_WINDOW_MS))
}

fn assert_marker_at_credits(
    label: &str,
    duration_ms: u64,
    act_break_ms: u64,
    credits_start_ms: u64,
    stderr: &str,
) {
    let tail_start = tail_start_ms(duration_ms);
    let black = parse_blackdetect(stderr, tail_start);
    assert_eq!(
        black.len(),
        2,
        "{label}: fixture should parse to the act-break fade and the credits roll, got {black:?}"
    );
    // Both runs pass the shared client/server sanity window, so only the
    // picker can tell them apart.
    assert!(
        credits_start_accepted(act_break_ms, duration_ms),
        "{label}: fixture act break must sit inside the trusted end window"
    );
    assert!(
        credits_start_accepted(credits_start_ms, duration_ms),
        "{label}: fixture credits start must sit inside the trusted end window"
    );

    let picked = pick_credits_start(duration_ms, &black, &[], None);
    let Some((start_ms, method)) = picked else {
        panic!("{label}: no local credits marker for a black credits roll that runs to the end of the file");
    };
    let off_by = start_ms.abs_diff(credits_start_ms);
    assert!(
        off_by <= CREDITS_AGREEMENT_MS,
        "{label}: local credits marker at {start_ms} ms ({method:?}) but the credits start at \
         {credits_start_ms} ms ({} s early). The act-break fade at {act_break_ms} ms was taken as \
         the credits, so Up next would pop {} s before the credits start.",
        credits_start_ms.saturating_sub(start_ms) / 1000,
        credits_start_ms.saturating_sub(start_ms) / 1000,
    );
}

#[test]
fn sitcom_act_break_before_the_tag_is_not_the_credits_start() {
    // 22:00 episode. The trusted window opens at 12:00 (last ten minutes,
    // which is later than halfway). Act break into the tag scene at 14:00,
    // a 1.5 s fade to black. The credits roll over black from 21:00 to the
    // end of the file.
    let duration_ms = 22 * 60 * 1000;
    let tail_start_s = tail_start_ms(duration_ms) as f64 / 1000.0;
    let act_break_ms = 14 * 60 * 1000;
    let credits_start_ms = 21 * 60 * 1000;
    let stderr = format!(
        "{}{}",
        black_line(act_break_ms as f64 / 1000.0 - tail_start_s, act_break_ms as f64 / 1000.0 - tail_start_s + 1.5),
        black_line(credits_start_ms as f64 / 1000.0 - tail_start_s, duration_ms as f64 / 1000.0 - tail_start_s - 0.04),
    );
    assert_marker_at_credits("22-minute sitcom", duration_ms, act_break_ms, credits_start_ms, &stderr);
}

#[test]
fn drama_last_act_break_is_not_the_credits_start() {
    // 45:00 episode, the Law & Order SVU shape from the issue. The trusted
    // window opens at 35:00. The last act break fades to black for 1.2 s at
    // 37:30. The credits roll over black from 43:20 to the end of the file.
    let duration_ms = 45 * 60 * 1000;
    let tail_start_s = tail_start_ms(duration_ms) as f64 / 1000.0;
    let act_break_ms = (37 * 60 + 30) * 1000;
    let credits_start_ms = (43 * 60 + 20) * 1000;
    let stderr = format!(
        "{}{}",
        black_line(act_break_ms as f64 / 1000.0 - tail_start_s, act_break_ms as f64 / 1000.0 - tail_start_s + 1.2),
        black_line(credits_start_ms as f64 / 1000.0 - tail_start_s, duration_ms as f64 / 1000.0 - tail_start_s - 0.04),
    );
    assert_marker_at_credits("45-minute drama", duration_ms, act_break_ms, credits_start_ms, &stderr);
}
