//! Adhoc artwork/metadata refresh driven by TV "Report a problem" reports.
//!
//! When a viewer files a problem report under the `Artwork` category, the
//! report lands in `client_errors` for triage like every other category —
//! and additionally kicks off a targeted re-scrape here: the reported asset
//! itself is always refreshed, plus whatever is directly related to it (every
//! episode of the same show for an episode report, the whole album group for
//! a track report via [`crate::scrape::scrape_one_track`]). Related entries
//! that already look complete are left alone; only the reported entry is
//! force-refreshed, so a 200-episode show with one bad poster doesn't cost
//! 200 TMDb lookups.
//!
//! The refresh runs as a fire-and-forget background task owned by
//! [`crate::serve::MediaService`] (see `report_error`), never inline in the
//! `/errors/report` request path. Refreshed rows bump `artwork_version`,
//! which flows into `artwork_etag` and the catalog thumbprint, so TVs pick
//! the new art/metadata up through their normal `/catalog/changes` feed and
//! versioned `/art/*` URLs with no client change.

use crate::roots::SharedRootResolver;
use crate::scrape::{scrape_one_track, scrape_one_video, ScrapeConfig};
use crate::store::{EntryRecord, Library};
use std::collections::HashSet;
use swarm_core::peer::{ClientErrorReport, MediaKind};

/// Substring of an [`ClientErrorReport`] message identifying the TV
/// "Report a problem" artwork category. The TV sends
/// `User reported a Artwork problem from the <surface>.` (see
/// `ProblemReportCategory::reportMessage` on the Fire TV side, whose labels
/// are documented there as stable specifically because the server-side
/// client-error queue shows them verbatim) — matching on the marker instead
/// of growing the wire struct keeps old servers accepting new reports and
/// new servers accepting old ones (`ClientErrorReport` denies unknown
/// fields, so a new `category` field would 400 across a version skew).
pub const ARTWORK_PROBLEM_MARKER: &str = "Artwork problem";

/// Upper bound on entries a single artwork report may re-scrape. The
/// reported asset always counts; related siblings beyond the cap are skipped
/// with a log line so one report can never turn into a library-wide scrape.
pub const MAX_ADHOC_ENTRIES: usize = 100;

/// True when `report` is a TV artwork problem report tied to a concrete
/// asset — the only shape that triggers an adhoc refresh.
pub fn is_artwork_problem_report(report: &ClientErrorReport) -> bool {
    report
        .entry_key
        .as_deref()
        .is_some_and(|key| !key.is_empty())
        && report.message.contains(ARTWORK_PROBLEM_MARKER)
}

/// Keys to refresh for `target`, target first: the target itself, plus — for
/// an episode carrying a `show_title` — every non-extra episode filed under
/// that same show (all seasons). Movies refresh just themselves (a movie is
/// a standalone asset), and tracks refresh just the reported row here
/// because [`scrape_one_track`] already expands one track to its whole
/// `(artist, album)` group internally.
pub fn related_entry_keys(target: &EntryRecord, entries: &[EntryRecord]) -> Vec<String> {
    let mut keys = vec![target.entry_key.clone()];
    if target.kind == MediaKind::Episode {
        if let Some(show) = target.show_title.as_deref() {
            for entry in entries {
                if entry.kind == MediaKind::Episode
                    && entry.extra_type.is_none()
                    && entry.entry_key != target.entry_key
                    && entry.show_title.as_deref() == Some(show)
                {
                    keys.push(entry.entry_key.clone());
                }
            }
        }
    }
    keys
}

/// Narrows [`related_entry_keys`] to what actually needs work: the reported
/// entry unconditionally (the viewer explicitly flagged it, even if it looks
/// complete — the stored match may simply be wrong), plus related siblings
/// whose provider metadata/artwork is still incomplete.
pub fn select_adhoc_targets(
    target: &EntryRecord,
    entries: &[EntryRecord],
    incomplete_keys: &HashSet<String>,
) -> Vec<EntryRecord> {
    let by_key: std::collections::HashMap<&str, &EntryRecord> =
        entries.iter().map(|e| (e.entry_key.as_str(), e)).collect();
    let mut selected = vec![target.clone()];
    for key in related_entry_keys(target, entries).into_iter().skip(1) {
        if incomplete_keys.contains(&key) {
            if let Some(entry) = by_key.get(key.as_str()) {
                selected.push((*entry).clone());
            }
        }
    }
    selected.truncate(MAX_ADHOC_ENTRIES);
    selected
}

/// Re-scrapes the reported asset and its related entries per
/// [`select_adhoc_targets`]. Missing rows, a missing TMDb key (movie/episode
/// art comes from TMDb, which requires one), and per-entry scrape failures
/// are logged and skipped — the report itself is already persisted by the
/// caller, so a refresh that can't run must never fail the report.
pub async fn run_adhoc_artwork_refresh(
    library: &Library,
    roots: &SharedRootResolver,
    config: &ScrapeConfig,
    entry_key: &str,
) {
    let target = match library.get(entry_key).await {
        Ok(Some(entry)) => entry,
        Ok(None) => match library.get_ignoring_availability(entry_key).await {
            Ok(Some(entry)) => entry,
            Ok(None) => {
                tracing::info!(entry_key, "adhoc artwork refresh: unknown entry, skipping");
                return;
            }
            Err(error) => {
                tracing::warn!(entry_key, %error, "adhoc artwork refresh: entry lookup failed");
                return;
            }
        },
        Err(error) => {
            tracing::warn!(entry_key, %error, "adhoc artwork refresh: entry lookup failed");
            return;
        }
    };
    if target.kind == MediaKind::Track {
        if let Err(error) = scrape_one_track(library, roots, config, &target).await {
            tracing::warn!(entry_key, %error, "adhoc artwork refresh: track re-scrape failed");
        }
        return;
    }
    if config
        .tmdb_api_key
        .as_deref()
        .is_none_or(|key| key.is_empty())
    {
        tracing::info!(
            entry_key,
            "adhoc artwork refresh: no TMDb key configured, skipping provider re-scrape"
        );
        return;
    }
    let entries = library.list().await.unwrap_or_default();
    let incomplete: HashSet<String> = library
        .incomplete_scrape()
        .await
        .map(|rows| rows.into_iter().map(|e| e.entry_key).collect())
        .unwrap_or_default();
    let targets = select_adhoc_targets(&target, &entries, &incomplete);
    if targets.len() >= MAX_ADHOC_ENTRIES {
        tracing::info!(
            entry_key,
            count = targets.len(),
            "adhoc artwork refresh: capped at MAX_ADHOC_ENTRIES"
        );
    }
    for entry in &targets {
        if entry.kind == MediaKind::Track {
            continue;
        }
        if let Err(error) = scrape_one_video(library, roots, config, entry, None).await {
            tracing::warn!(%entry.entry_key, %error, "adhoc artwork refresh: re-scrape failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, kind: MediaKind, show: Option<&str>) -> EntryRecord {
        EntryRecord {
            entry_key: key.into(),
            relative_path: format!("{key}.mkv"),
            kind,
            title: key.into(),
            size: 1,
            modified_time: 0,
            fingerprint: "fp".into(),
            artist: None,
            album: None,
            track_number: None,
            show_title: show.map(str::to_string),
            season: None,
            episode: None,
            year: None,
            duration_secs: None,
            video: None,
            audio: None,
            scraped_title: None,
            episode_title: None,
            genres: vec![],
            artwork_version: 0,
            cast: vec![],
            overview: None,
            rating: None,
            community_rating: None,
            community_rating_votes: None,
            parent_entry_key: None,
            extra_type: None,
            extra_title: None,
            extra_relative_path: None,
            extra_category_path: None,
            added_at_ms: None,
        }
    }

    fn report(message: &str, entry_key: Option<&str>) -> ClientErrorReport {
        ClientErrorReport {
            device_id: "tv".into(),
            device_name: "Fire TV".into(),
            entry_key: entry_key.map(str::to_string),
            asset_title: None,
            kind: None,
            message: message.into(),
            context: None,
            occurred_at_ms: 0,
        }
    }

    #[test]
    fn artwork_report_with_entry_key_triggers() {
        assert!(is_artwork_problem_report(&report(
            "User reported a Artwork problem from the Fire TV.",
            Some("abc123")
        )));
    }

    #[test]
    fn non_artwork_report_does_not_trigger() {
        assert!(!is_artwork_problem_report(&report(
            "User reported a Playback Video problem from the Fire TV.",
            Some("abc123")
        )));
    }

    #[test]
    fn artwork_report_without_entry_key_does_not_trigger() {
        assert!(!is_artwork_problem_report(&report(
            "User reported a Artwork problem from the Fire TV.",
            None
        )));
        assert!(!is_artwork_problem_report(&report(
            "User reported a Artwork problem from the Fire TV.",
            Some("")
        )));
    }

    #[test]
    fn episode_refresh_covers_whole_show_across_seasons() {
        let target = entry("e1", MediaKind::Episode, Some("Daria"));
        let entries = vec![
            target.clone(),
            entry("e2", MediaKind::Episode, Some("Daria")),
            entry("e3", MediaKind::Episode, Some("Daria")),
            entry("other", MediaKind::Episode, Some("Friends")),
            entry("movie", MediaKind::Movie, None),
        ];
        let keys = related_entry_keys(&target, &entries);
        assert_eq!(keys, vec!["e1", "e2", "e3"]);
    }

    #[test]
    fn movie_refresh_is_just_itself() {
        let target = entry("m1", MediaKind::Movie, None);
        let entries = vec![target.clone(), entry("m2", MediaKind::Movie, None)];
        assert_eq!(related_entry_keys(&target, &entries), vec!["m1"]);
    }

    #[test]
    fn selection_always_includes_reported_entry_but_only_incomplete_siblings() {
        let target = entry("e1", MediaKind::Episode, Some("Daria"));
        let sibling_complete = entry("e2", MediaKind::Episode, Some("Daria"));
        let sibling_missing = entry("e3", MediaKind::Episode, Some("Daria"));
        let entries = vec![target.clone(), sibling_complete, sibling_missing.clone()];
        // Even the reported entry is selected when nothing is incomplete.
        let selected = select_adhoc_targets(&target, &entries, &HashSet::new());
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].entry_key, "e1");
        // A missing sibling joins; a complete one stays out.
        let incomplete: HashSet<String> = ["e2".to_string()].into_iter().collect();
        let selected = select_adhoc_targets(&target, &entries, &incomplete);
        let keys: Vec<&str> = selected.iter().map(|e| e.entry_key.as_str()).collect();
        assert_eq!(keys, vec!["e1", "e2"]);
    }
}
