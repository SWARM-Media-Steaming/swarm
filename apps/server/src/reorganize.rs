//! "Reorganize this media folder" planner for the AI tab (issue #235).
//!
//! Every video file `swarm_media::classify` already parses gets a canonical
//! on-disk path computed with **no AI call at all** — the scanner already
//! understands these files (however messy the scene-release filename), this
//! just gives the folder layout the same clean, consistent shape for a
//! human reading it in Finder/Explorer. AI is only asked to guess a title
//! for the long tail `classify` can't parse (see `guess_with_ai`), and even
//! then the guess only ever improves one more *proposed* item in the plan a
//! person must approve — nothing here touches disk until `apply_plan` runs,
//! and `apply_plan` never deletes anything: a blocked move (destination
//! already exists, cross-device rename) is skipped and reported, never
//! forced past.
//!
//! Movies, TV episodes, and music tracks (issue #300) are all covered.
//! Tracks never go through AI or TMDb — `swarm_media::classify` already
//! recognizes and flattens the intermediate "category" grouping folders
//! (`Album`, `Compilation`, …) some libraries insert between artist and
//! album, and the rare loose track with no album folder at all falls back
//! to the file's own embedded tags (the same `swarm_media::tags::read_tags`
//! the scanner's cataloging path already uses) rather than a guess; a track
//! with no album either way is left out of the plan.

use crate::ai::AiClient;
use futures_util::{stream, StreamExt};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use swarm_core::peer::MediaKind;
use swarm_media::classify::{self, Classified};
use swarm_media::plex::{self, PlexValidationIssue};
use swarm_media::roots::MediaRootAssetType;
use swarm_media::scrape::tmdb::TmdbClient;
use swarm_media::subtitles::{parse_subtitle_name, subtitle_extension};

/// Cap on how many AI calls one scan will make, so a folder full of
/// ambiguous names can't turn into an unbounded (and unboundedly expensive)
/// run. Files beyond the cap still use the deterministic classifier and are
/// never silently omitted from the plan.
const MAX_AI_GUESSES: usize = 25;

/// Common artwork extensions considered for orphan detection (issue #298),
/// alongside `swarm_media::subtitles::subtitle_extension`. Deliberately a
/// small, well-known set rather than every image format — this only needs
/// to catch the loose poster/thumbnail leftovers a past rename left behind,
/// not classify every image file in a library.
const ORPHAN_ARTWORK_EXTS: &[&str] = &["jpg", "jpeg", "png"];

/// The top-level holding folder orphaned sidecars are proposed into (issue
/// #298) — never deleted, just moved out of the way so nothing else can
/// collide with it (see `scan_root`'s orphan pass doc comment).
const ORPHANED_FOLDER: &str = "_orphaned";

/// The top-level holding folder confirmed content duplicates are proposed
/// into (issue #299) — mirrors `_orphaned/`: never deleted, and the original
/// relative path is preserved underneath so it can never collide with
/// anything else already there. See `resolve_destination`.
const DUPLICATES_FOLDER: &str = "_duplicates";

#[derive(Debug, Clone, serde::Serialize)]
pub struct ReorgItem {
    /// Path relative to the scanned root, forward-slashed.
    pub from: String,
    pub to: String,
    /// Another configured root that owns `to`. `None` means the scanned
    /// root. This keeps cross-library corrections explicit in review while
    /// allowing the same apply journal and Undo path to handle them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_root_label: Option<String>,
    /// `"video"`, `"track"` (issue #300: a music file proposed for a move
    /// to its canonical `Artist/Album/Track.ext` path), `"subtitle"` (a
    /// sidecar riding along with its video), `"orphan"` (issue #298: a
    /// subtitle/artwork leftover with no matching video anywhere in the
    /// root, proposed for a move into `_orphaned/` rather than a rename),
    /// or `"duplicate"` (issue #299: the file already at the proposed
    /// destination is byte-identical — this item is proposed for a move
    /// into `_duplicates/` instead, and the already-canonical file at the
    /// original destination is left alone).
    pub kind: &'static str,
    pub ai_assisted: bool,
    /// `Some("tmdb")` when `classify` found a movie title but no year in the
    /// filename and a confident TMDb lookup (see
    /// `TmdbClient::confident_movie_year`) filled it in for this canonical
    /// path — distinct from `ai_assisted`, which is about identifying an
    /// otherwise unclassifiable file rather than enriching one `classify`
    /// already placed.
    pub year_source: Option<&'static str>,
    /// `Some(reason)` when this item must not be applied (e.g. the
    /// destination already exists) — carried in the plan so the UI can show
    /// *why* an item is excluded rather than silently dropping it.
    pub conflict: Option<String>,
}

/// One currently-configured media root's label and the [`MediaKind`] it's
/// expected to hold, derived by the caller from `Settings::media_roots`'
/// `RootAssetType` (`Movies` → `Some(MediaKind::Movie)`, `Shows` →
/// `Some(MediaKind::Episode)`, `Music` → `Some(MediaKind::Track)`, `Mixed`
/// and `PhotosVideos` → `None`, since neither imposes a classifiable
/// expectation). Kept as this crate's own lightweight shape — `settings.rs`
/// lives only in the gui binary crate, not this library crate — rather than
/// importing `RootAssetType` directly (issue #301).
#[derive(Debug, Clone)]
pub struct RootExpectation {
    pub label: String,
    pub expected_kind: Option<MediaKind>,
}

/// One file whose classified kind doesn't match the asset type of the root
/// it's currently sitting under — e.g. a feature film inside a Shows root
/// (issue #301, see `docs/PLEX_COMPATIBILITY_AUDIT.md`). Kept distinct from
/// [`ReorgItem`] so detection remains read-only; [`plan_misplaced_moves`]
/// performs the explicit, reviewed conversion when exactly one configured
/// root owns the detected kind.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MisplacedItem {
    /// Path relative to the scanned root, forward-slashed.
    pub path: String,
    /// `"movie"`, `"episode"`, or `"track"` — the kind `classify` assigned.
    pub kind: &'static str,
    /// The label of the root this file is currently sitting under.
    pub current_root_label: String,
    /// The label of the one currently-configured root whose asset type
    /// actually matches this file's classified kind.
    pub correct_root_label: String,
}

/// Walks `root` and flags every media file whose classified kind doesn't
/// match `root_label`'s expected kind in `all_roots`, but only when exactly
/// one *other* currently-configured root's expected kind matches — with
/// zero or more than one candidate the correct destination is ambiguous, so
/// the file is left out of the report entirely rather than guessed at (see
/// the issue's non-negotiable constraint). A root with no expectation
/// (`Mixed`/`PhotosVideos`, or a label `all_roots` doesn't recognize) never
/// reports anything, since nothing about it is "wrong".
pub fn find_misplaced_content(
    root_label: &str,
    root: &Path,
    all_roots: &[RootExpectation],
) -> std::io::Result<Vec<MisplacedItem>> {
    find_misplaced_content_impl(root_label, root, all_roots, None)
}

/// Root-aware misplaced detection. In a Shows root, recognized extras stay
/// episodes while year-bearing feature films remain movies, eliminating the
/// old false report that every Aqua Teen featurette belonged in Movies.
pub fn find_misplaced_content_for_asset_type(
    root_label: &str,
    root: &Path,
    all_roots: &[RootExpectation],
    asset_type: MediaRootAssetType,
) -> std::io::Result<Vec<MisplacedItem>> {
    find_misplaced_content_impl(root_label, root, all_roots, Some(asset_type))
}

/// Reuses a root inventory already collected for the main cleanup pass.
/// This avoids a second recursive SMB/NFS traversal solely to detect media
/// stored under the wrong configured root.
pub fn find_misplaced_content_for_asset_type_in_inventory(
    root_label: &str,
    inventory: &RootInventory,
    all_roots: &[RootExpectation],
    asset_type: MediaRootAssetType,
) -> Vec<MisplacedItem> {
    find_misplaced_content_in_files(root_label, &inventory.files, all_roots, Some(asset_type))
}

fn find_misplaced_content_impl(
    root_label: &str,
    root: &Path,
    all_roots: &[RootExpectation],
    asset_type: Option<MediaRootAssetType>,
) -> std::io::Result<Vec<MisplacedItem>> {
    let inventory = RootInventory::collect(root)?;
    Ok(find_misplaced_content_in_files(
        root_label,
        &inventory.files,
        all_roots,
        asset_type,
    ))
}

fn find_misplaced_content_in_files(
    root_label: &str,
    all_files: &[PathBuf],
    all_roots: &[RootExpectation],
    asset_type: Option<MediaRootAssetType>,
) -> Vec<MisplacedItem> {
    let Some(current) = all_roots.iter().find(|r| r.label == root_label) else {
        return Vec::new();
    };
    let Some(current_expected) = current.expected_kind else {
        return Vec::new();
    };
    let known_shows = asset_type
        .filter(|kind| *kind == MediaRootAssetType::Shows)
        .map_or_else(Vec::new, |_| known_show_roots(all_files));
    let no_damaged_owners = HashMap::new();

    let mut misplaced = Vec::new();
    for relative in all_files {
        let unix_relative = to_unix(relative);
        let Some((_, is_audio)) = classify::media_extension(&unix_relative) else {
            continue;
        };
        // Video extras bundled with an album are valid music-library
        // companions, not feature films merely because their extension is
        // recognized by the generic video classifier.
        if asset_type == Some(MediaRootAssetType::Music) && !is_audio {
            continue;
        }
        let classified = match asset_type {
            Some(MediaRootAssetType::Shows) => classify_for_reorganization(
                &unix_relative,
                MediaRootAssetType::Shows,
                &known_shows,
                &no_damaged_owners,
            ),
            _ => classify::classify(&unix_relative),
        };
        let Some(classified) = classified else {
            continue;
        };
        if classified.kind == current_expected {
            continue;
        }
        let mut candidates = all_roots
            .iter()
            .filter(|r| r.label != root_label && r.expected_kind == Some(classified.kind));
        let Some(correct) = candidates.next() else {
            continue; // no configured root of the right kind — nowhere to point at
        };
        if candidates.next().is_some() {
            continue; // ambiguous — more than one root of the right kind
        }
        misplaced.push(MisplacedItem {
            path: unix_relative,
            kind: media_kind_label(classified.kind),
            current_root_label: root_label.to_string(),
            correct_root_label: correct.label.clone(),
        });
    }
    misplaced
}

/// Builds reviewed moves from one root into the single configured root that
/// owns each misplaced item. Cross-root moves use the same rename-only,
/// no-overwrite semantics as ordinary reorganization and bring subtitle
/// sidecars along with their video.
pub async fn plan_misplaced_moves(
    source_root: &Path,
    destination_root: &Path,
    destination_root_label: &str,
    misplaced: &[MisplacedItem],
) -> Vec<ReorgItem> {
    let mut items = Vec::new();
    let mut planned_targets = HashSet::new();
    for finding in misplaced
        .iter()
        .filter(|item| item.correct_root_label == destination_root_label)
    {
        let Some((ext, is_audio)) = classify::media_extension(&finding.path) else {
            continue;
        };
        if is_audio {
            continue;
        }
        let Some(classified) = classify::classify(&finding.path) else {
            continue;
        };
        let canonical = canonical_video_path(&classified, ext);
        let (to, kind, target_root_label, conflict) = if classified.kind == MediaKind::Movie {
            resolve_cross_root_movie_destination(
                source_root,
                destination_root,
                destination_root_label,
                &finding.path,
                &canonical,
                "video",
                &mut planned_targets,
            )
            .await
        } else {
            resolve_cross_root_destination(
                source_root,
                destination_root,
                destination_root_label,
                &finding.path,
                &canonical,
                "video",
                &mut planned_targets,
            )
            .await
        };
        let video_has_conflict = conflict.is_some();
        items.push(ReorgItem {
            from: finding.path.clone(),
            to: to.clone(),
            kind,
            destination_root_label: target_root_label.clone(),
            ai_assisted: false,
            year_source: None,
            conflict,
        });

        if video_has_conflict {
            continue;
        }

        let sidecar_target = to;
        for (sub_from, sub_to) in find_sidecar_moves(source_root, &finding.path, &sidecar_target) {
            let (to, kind, sidecar_root_label, conflict) = if target_root_label.is_some() {
                resolve_cross_root_destination(
                    source_root,
                    destination_root,
                    destination_root_label,
                    &sub_from,
                    &sub_to,
                    "subtitle",
                    &mut planned_targets,
                )
                .await
            } else {
                let (to, kind, conflict) = resolve_destination(
                    source_root,
                    &sub_from,
                    &sub_to,
                    "subtitle",
                    &mut planned_targets,
                )
                .await;
                (to, kind, None, conflict)
            };
            items.push(ReorgItem {
                from: sub_from,
                to,
                kind,
                destination_root_label: sidecar_root_label,
                ai_assisted: false,
                year_source: None,
                conflict,
            });
        }
    }
    items
}

fn media_kind_label(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Movie => "movie",
        MediaKind::Episode => "episode",
        MediaKind::Track => "track",
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ReorgPlan {
    pub root_label: String,
    pub items: Vec<ReorgItem>,
    pub ai_assisted_count: u32,
    /// Movie items whose `(Year)` came from a TMDb lookup rather than the
    /// filename itself (see `ReorgItem::year_source`).
    pub tmdb_year_count: u32,
    pub conflict_count: u32,
    /// Count of `kind == "orphan"` items — subtitle/artwork leftovers with
    /// no matching video anywhere in the root (issue #298).
    pub orphan_count: u32,
    /// Count of `kind == "duplicate"` items — confirmed byte-identical
    /// duplicates of a file already at its canonical destination, proposed
    /// for a move into `_duplicates/` rather than left as a dead-end
    /// conflict (issue #299).
    pub duplicate_count: u32,
    /// Every deterministic Plex-conformance problem found in the root
    /// (issue #247) — the complete list, unlike the bounded best-effort
    /// subset a library scan reports. Each carries the current path, the
    /// problem, the expected Plex-compatible structure, and a recommended
    /// fix, so the AI helper can offer automatic repair.
    pub validation: Vec<PlexValidationIssue>,
}

/// One immutable directory inventory shared by every cleanup analysis for a
/// configured root. Paths are relative to the root and sorted so planner
/// output remains deterministic across platforms and filesystems.
#[derive(Debug, Clone)]
pub struct RootInventory {
    files: Vec<PathBuf>,
}

impl RootInventory {
    pub fn collect(root: &Path) -> std::io::Result<Self> {
        let mut files = Vec::new();
        walk(root, root, &mut files)?;
        files.sort();
        Ok(Self { files })
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }
}

/// Walks `root` (a configured media root's real path) and proposes a
/// rename/move for every video whose canonical path differs from its
/// current one. `ai`, when given, is used only for files `classify` cannot
/// place at all — see the module doc comment. `tmdb`, when given, is used
/// only to backfill a missing movie year (issue #297) — never to identify a
/// file `classify` and `ai` both failed to place.
pub async fn scan_root(
    root_label: &str,
    root: &Path,
    ai: Option<&AiClient>,
    tmdb: Option<&TmdbClient>,
) -> std::io::Result<ReorgPlan> {
    scan_root_for_asset_type(root_label, root, MediaRootAssetType::Mixed, ai, tmdb).await
}

/// Root-aware form of [`scan_root`]. A configured Shows root must not use
/// the classifier's generic, last-resort movie interpretation for unnumbered
/// bonus clips: doing that produced one top-level `Title/Title.ext` folder
/// per trailer, interview, and featurette. The declared root type supplies
/// the structural context the normal library scan already uses.
pub async fn scan_root_for_asset_type(
    root_label: &str,
    root: &Path,
    asset_type: MediaRootAssetType,
    ai: Option<&AiClient>,
    tmdb: Option<&TmdbClient>,
) -> std::io::Result<ReorgPlan> {
    let inventory = RootInventory::collect(root)?;
    let mut tmdb_year_cache = HashMap::new();
    scan_inventory_for_asset_type(
        root_label,
        root,
        asset_type,
        &inventory,
        ai,
        tmdb,
        &mut tmdb_year_cache,
    )
    .await
}

/// Plans cleanup from an existing root inventory and a durable TMDb result
/// cache. The caller can reuse the same inventory for misplaced-content
/// detection and persist the updated cache after this returns.
pub async fn scan_inventory_for_asset_type(
    root_label: &str,
    root: &Path,
    asset_type: MediaRootAssetType,
    inventory: &RootInventory,
    ai: Option<&AiClient>,
    tmdb: Option<&TmdbClient>,
    tmdb_year_cache: &mut HashMap<String, Option<u32>>,
) -> std::io::Result<ReorgPlan> {
    let video_files = &inventory.files;
    let known_show_roots = if asset_type == MediaRootAssetType::Shows {
        known_show_roots(video_files)
    } else {
        Vec::new()
    };
    let damaged_path_owners = if asset_type == MediaRootAssetType::Shows {
        infer_damaged_path_owners(root, video_files, &known_show_roots).await
    } else {
        HashMap::new()
    };
    prefetch_movie_years(
        video_files,
        asset_type,
        &known_show_roots,
        &damaged_path_owners,
        tmdb,
        tmdb_year_cache,
    )
    .await;

    let mut items = Vec::new();
    let mut ai_assisted_count = 0u32;
    let mut ai_budget = MAX_AI_GUESSES;
    let mut planned_targets: HashSet<String> = HashSet::new();

    for relative in video_files {
        let unix_relative = to_unix(relative);
        let Some((ext, is_audio)) = classify::media_extension(&unix_relative) else {
            continue;
        };

        if is_audio {
            if let Some(item) = plan_track(root, &unix_relative, ext, &mut planned_targets).await {
                let artwork_moves = if item.conflict.is_none() {
                    find_managed_artwork_moves(video_files, &unix_relative, &item.to, true)
                } else {
                    Vec::new()
                };
                items.push(item);
                for (artwork_from, artwork_to) in artwork_moves {
                    let (to, kind, conflict) = resolve_destination(
                        root,
                        &artwork_from,
                        &artwork_to,
                        "artwork",
                        &mut planned_targets,
                    )
                    .await;
                    items.push(ReorgItem {
                        from: artwork_from,
                        to,
                        kind,
                        destination_root_label: None,
                        ai_assisted: false,
                        year_source: None,
                        conflict,
                    });
                }
            }
            continue;
        }
        if asset_type == MediaRootAssetType::Music {
            continue;
        }
        if asset_type == MediaRootAssetType::Movies
            && classify::classify(&unix_relative).is_some_and(|item| item.kind != MediaKind::Movie)
        {
            continue;
        }

        // `classify` deliberately has a best-effort movie fallback for every
        // recognized video extension. Keep that result even when it lacks a
        // year: dropping it here was why large flat libraries left most of
        // their files untouched once the bounded AI budget was exhausted.
        let Some(deterministic) = classify_for_reorganization(
            &unix_relative,
            asset_type,
            &known_show_roots,
            &damaged_path_owners,
        ) else {
            continue;
        };
        let deterministic = repair_season_bonus_filename(&unix_relative, deterministic);
        let (classified, ai_assisted) = if !is_confident(&deterministic) && ai_budget > 0 {
            if let Some(client) = ai {
                ai_budget -= 1;
                match guess_with_ai(client, &unix_relative).await {
                    Some(guess) => (guess, true),
                    None => (deterministic, false),
                }
            } else {
                (deterministic, false)
            }
        } else {
            (deterministic, false)
        };

        // Plex explicitly permits an episode title after SxxEyy. Do not
        // rewrite an already-valid file merely because SWARM's shortest
        // canonical basename omits that optional title. This also makes a
        // second cleanup scan idempotent for existing alternate encodes.
        if episode_path_is_already_plex_compatible(&unix_relative, &classified) {
            continue;
        }

        let (classified, year_source) =
            fill_missing_movie_year(classified, tmdb, tmdb_year_cache).await;
        let canonical = canonical_video_path(&classified, ext);
        if canonical == unix_relative {
            continue;
        }
        let (to, kind, conflict) = if classified.kind == MediaKind::Movie {
            resolve_movie_destination(
                root,
                &unix_relative,
                &canonical,
                "video",
                &mut planned_targets,
            )
            .await
        } else {
            resolve_destination(root, &unix_relative, &canonical, "video", &mut planned_targets)
                .await
        };
        if ai_assisted && to != unix_relative {
            ai_assisted_count += 1;
        }
        let video_has_conflict = conflict.is_some();
        items.push(ReorgItem {
            from: unix_relative.clone(),
            to: to.clone(),
            kind,
            destination_root_label: None,
            ai_assisted,
            year_source,
            conflict,
        });

        if video_has_conflict {
            continue;
        }

        for (sub_from, sub_to) in find_sidecar_moves(root, &unix_relative, &to) {
            let (to, kind, conflict) =
                resolve_destination(root, &sub_from, &sub_to, "subtitle", &mut planned_targets).await;
            items.push(ReorgItem {
                from: sub_from,
                to,
                kind,
                destination_root_label: None,
                ai_assisted,
                year_source,
                conflict,
            });
        }
        for (artwork_from, artwork_to) in
            find_managed_artwork_moves(video_files, &unix_relative, &to, false)
        {
            let (to, kind, conflict) = resolve_destination(
                root,
                &artwork_from,
                &artwork_to,
                "artwork",
                &mut planned_targets,
            )
            .await;
            items.push(ReorgItem {
                from: artwork_from,
                to,
                kind,
                destination_root_label: None,
                ai_assisted,
                year_source,
                conflict,
            });
        }
    }

    if asset_type == MediaRootAssetType::Shows {
        let mut already_planned: HashSet<String> =
            items.iter().map(|item| item.from.clone()).collect();
        for (alias_from, alias_to, kind) in nfo_declared_show_alias_moves(
            root,
            &video_files,
            &known_show_roots,
            &already_planned,
        ) {
            let (to, kind, conflict) = resolve_destination(
                root,
                &alias_from,
                &alias_to,
                kind,
                &mut planned_targets,
            )
            .await;
            already_planned.insert(alias_from.clone());
            items.push(ReorgItem {
                from: alias_from,
                to,
                kind,
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict,
            });
        }
        for (alias_from, alias_to, kind) in artwork_only_show_alias_moves(
            &video_files,
            &known_show_roots,
            &already_planned,
        ) {
            let (to, kind, conflict) = resolve_destination(
                root,
                &alias_from,
                &alias_to,
                kind,
                &mut planned_targets,
            )
            .await;
            items.push(ReorgItem {
                from: alias_from,
                to,
                kind,
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict,
            });
        }
    }

    if asset_type == MediaRootAssetType::Movies {
        for (sidecar_from, sidecar_to) in find_relocated_movie_sidecars(&video_files, &items) {
            let (to, kind, conflict) = resolve_destination(
                root,
                &sidecar_from,
                &sidecar_to,
                "subtitle",
                &mut planned_targets,
            )
            .await;
            items.push(ReorgItem {
                from: sidecar_from,
                to,
                kind,
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict,
            });
        }
    }

    // Album art and disc-bundled assets have conventions that are not
    // movie/TV sidecars. Never sweep them into `_orphaned` in a Music root.
    if asset_type != MediaRootAssetType::Music {
        for (orphan_from, orphan_to) in find_orphans(&video_files, &items) {
            let (to, kind, conflict) = resolve_destination(
                root,
                &orphan_from,
                &orphan_to,
                "orphan",
                &mut planned_targets,
            )
            .await;
            items.push(ReorgItem {
                from: orphan_from,
                to,
                kind,
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict,
            });
        }
    }

    // Deterministic Plex-conformance validation over every media file in
    // the root — movies, episodes, and tracks alike, not just the videos
    // considered for a move above.
    let mut validation = Vec::new();
    for relative in video_files {
        let unix_relative = to_unix(relative);
        let Some((_, is_audio)) = classify::media_extension(&unix_relative) else {
            continue;
        };
        if asset_type == MediaRootAssetType::Music && !is_audio {
            continue;
        }
        let classified = classify_for_reorganization(
            &unix_relative,
            asset_type,
            &known_show_roots,
            &damaged_path_owners,
        );
        if let Some(issue) = plex::validate_media_file(&unix_relative, classified.as_ref()) {
            validation.push(issue);
        }
    }

    // A source path can only be acted on once. This is a final fail-safe for
    // overlapping repair passes and prevents repeated scans from presenting
    // one movie as several numbered alternate destinations.
    let mut seen_sources = HashSet::new();
    items.retain(|item| seen_sources.insert(item.from.clone()));
    drop_items_in_place(&mut items);

    let conflict_count = items.iter().filter(|i| i.conflict.is_some()).count() as u32;
    let orphan_count = items.iter().filter(|i| i.kind == "orphan").count() as u32;
    let duplicate_count = items.iter().filter(|i| i.kind == "duplicate").count() as u32;
    let tmdb_year_count = items
        .iter()
        .filter(|item| item.kind == "video" && item.year_source.is_some())
        .count() as u32;
    Ok(ReorgPlan {
        root_label: root_label.to_string(),
        items,
        ai_assisted_count,
        tmdb_year_count,
        conflict_count,
        orphan_count,
        duplicate_count,
        validation,
    })
}

fn artwork_only_show_alias_moves(
    files: &[PathBuf],
    known_shows: &[String],
    already_planned: &HashSet<String>,
) -> Vec<(String, String, &'static str)> {
    let mut top_has_video = HashSet::new();
    for relative in files {
        let path = to_unix(relative);
        let Some(top) = path.split('/').next() else { continue };
        if classify::media_extension(&path).is_some_and(|(_, is_audio)| !is_audio) {
            top_has_video.insert(top.to_ascii_lowercase());
        }
    }

    let mut moves = Vec::new();
    for relative in files {
        let path = to_unix(relative);
        if already_planned.contains(&path) {
            continue;
        }
        let parts: Vec<&str> = path.split('/').collect();
        let Some(alias) = parts.first().copied() else { continue };
        if parts.len() < 2 || top_has_video.contains(&alias.to_ascii_lowercase()) {
            continue;
        }
        let alias_key = normalized_show_key(alias);
        let matching: Vec<&String> = known_shows
            .iter()
            .filter(|show| {
                !show.eq_ignore_ascii_case(alias) && normalized_show_key(show) == alias_key
            })
            .collect();
        if matching.len() != 1 {
            continue;
        }
        let file_name = parts.last().copied().unwrap_or_default();
        let kind = if subtitle_extension(file_name).is_some() {
            "subtitle"
        } else if file_name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ORPHAN_ARTWORK_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        {
            "artwork"
        } else {
            continue;
        };
        let mut remainder: Vec<String> = parts[1..].iter().map(|part| (*part).to_string()).collect();
        if let Some(first) = remainder.first_mut() {
            if let Some(season) = season_number_from_folder(first) {
                *first = format!("Season {season:02}");
            }
        }
        moves.push((
            path,
            format!("{}/{}", matching[0], remainder.join("/")),
            kind,
        ));
    }
    moves
}

/// Uses a top-level `tvshow.nfo` title as the authoritative series name
/// when an older organizer stripped a year-like suffix from the video
/// folder. For example, `Sealab 2021/tvshow.nfo` declares the actual show
/// title while the videos were incorrectly moved to `Sealab/`. Every file
/// from both roots is planned under the declared title, with season folders
/// normalized, so artwork, metadata, subtitles, and episodes converge.
fn nfo_declared_show_alias_moves(
    root: &Path,
    files: &[PathBuf],
    known_shows: &[String],
    already_planned: &HashSet<String>,
) -> Vec<(String, String, &'static str)> {
    let mut declarations = Vec::new();
    for relative in files {
        let parts: Vec<String> = relative
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        if parts.len() != 2 || !parts[1].eq_ignore_ascii_case("tvshow.nfo") {
            continue;
        }
        let Ok(document) = std::fs::read(root.join(relative)) else {
            continue;
        };
        let document = swarm_core::text::decode(&document);
        let Some(title) = xml_element_text(&document, "title") else {
            continue;
        };
        let title_key = normalized_show_key(&title);
        let base_key = trailing_year_like_title(&title)
            .map(normalized_show_key)
            .unwrap_or_default();
        let matching: Vec<&String> = known_shows
            .iter()
            .filter(|show| {
                let show_key = normalized_show_key(show);
                show_key == title_key || (!base_key.is_empty() && show_key == base_key)
            })
            .collect();
        if matching.len() == 1 && !matching[0].eq_ignore_ascii_case(&title) {
            let folder = folder_name(sanitize(&title), cfg!(windows));
            declarations.push((parts[0].clone(), matching[0].clone(), folder));
        }
    }

    let mut moves = Vec::new();
    for (metadata_root, video_root, canonical_title) in declarations {
        for relative in files {
            let path = to_unix(relative);
            if already_planned.contains(&path) {
                continue;
            }
            let parts: Vec<&str> = path.split('/').collect();
            let Some(top) = parts.first().copied() else { continue };
            if !top.eq_ignore_ascii_case(&metadata_root)
                && !top.eq_ignore_ascii_case(&video_root)
            {
                continue;
            }
            let mut remainder: Vec<String> =
                parts[1..].iter().map(|part| (*part).to_string()).collect();
            if let Some(first) = remainder.first_mut() {
                if let Some(season) = season_number_from_folder(first) {
                    *first = format!("Season {season:02}");
                }
            }
            let target = format!("{canonical_title}/{}", remainder.join("/"));
            if path == target {
                continue;
            }
            moves.push((path.clone(), target, reorg_kind_for_path(&path)));
        }
    }
    moves
}

fn reorg_kind_for_path(path: &str) -> &'static str {
    if let Some((_, is_audio)) = classify::media_extension(path) {
        if is_audio { "track" } else { "video" }
    } else if subtitle_extension(path).is_some() {
        "subtitle"
    } else if path.rsplit_once('.').is_some_and(|(_, extension)| {
        ORPHAN_ARTWORK_EXTS.contains(&extension.to_ascii_lowercase().as_str())
    }) {
        "artwork"
    } else {
        "metadata"
    }
}

fn xml_element_text(document: &str, element: &str) -> Option<String> {
    let lower = document.to_ascii_lowercase();
    let opening = format!("<{element}>");
    let closing = format!("</{element}>");
    let start = lower.find(&opening)? + opening.len();
    let end = lower.get(start..)?.find(&closing)? + start;
    let value = document.get(start..end)?.trim();
    (!value.is_empty()).then(|| {
        value
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
    })
}

fn trailing_year_like_title(title: &str) -> Option<&str> {
    let (base, suffix) = title.trim().rsplit_once(' ')?;
    suffix
        .parse::<u32>()
        .ok()
        .filter(|year| (1900..=2099).contains(year))
        .map(|_| base.trim())
}

fn normalized_show_key(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn episode_path_is_already_plex_compatible(relative_path: &str, classified: &Classified) -> bool {
    if classified.kind != MediaKind::Episode
        || classified.extra_kind.is_some()
        || classified.episode.is_none()
    {
        return false;
    }
    let Some(show) = classified.show_title.as_deref() else {
        return false;
    };
    let parts: Vec<&str> = relative_path.split('/').collect();
    let Some(root_show) = parts.first() else {
        return false;
    };
    normalized_show_key(root_show) == normalized_show_key(show)
        && parts
            .iter()
            .any(|part| season_number_from_folder(part) == classified.season)
}

fn season_number_from_folder(folder: &str) -> Option<u32> {
    let lower = folder.to_ascii_lowercase();
    let rest = lower.strip_prefix("season")?.trim_start();
    let digits: String = rest.chars().take_while(|character| character.is_ascii_digit()).collect();
    (!digits.is_empty()).then(|| digits.parse().ok()).flatten()
}

/// Top-level directories already proven to be real shows by at least one
/// numbered episode. These anchors let a second reorganization run repair
/// the bad singleton folders created by the old algorithm, e.g.
/// `Friends - Gag Reel/Friends - Gag Reel.mkv` back under `Friends/`.
fn known_show_roots(files: &[PathBuf]) -> Vec<String> {
    let mut roots = Vec::new();
    for relative in files {
        let path = to_unix(relative);
        let Some(classified) = classify::classify(&path) else {
            continue;
        };
        if classified.kind != MediaKind::Episode || classified.episode.is_none() {
            continue;
        }
        let Some(top) = path.split('/').next().filter(|part| !part.is_empty()) else {
            continue;
        };
        if is_reserved_top_level(top) {
            continue;
        }
        if !roots.iter().any(|known: &String| known.eq_ignore_ascii_case(top)) {
            roots.push(top.to_string());
        }
    }
    roots.sort_by_key(|name| std::cmp::Reverse(name.len()));
    roots
}

fn is_reserved_top_level(name: &str) -> bool {
    name.starts_with('_')
        || plex::PlexExtraKind::from_dir_name(name).is_some()
        || matches!(name.to_ascii_lowercase().as_str(), "extras" | "images" | "sample" | "samples")
}

/// Recovers owners inside a damaged top-level category only when ffprobe
/// metadata names exactly one already proven show. A category can contain
/// material from multiple shows, so ownership is recorded per video. An
/// untagged video inherits its season/category group's owner only when every
/// tagged video in that group agrees; mixed and wholly untagged groups stay
/// untouched for review.
async fn infer_damaged_path_owners(
    root: &Path,
    files: &[PathBuf],
    known_shows: &[String],
) -> HashMap<String, String> {
    let mut candidates = Vec::new();
    for relative in files {
        let parts: Vec<String> = relative
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        let Some(top) = parts.first() else { continue };
        if !is_reserved_top_level(top)
            || !classify::media_extension(&to_unix(relative))
                .is_some_and(|(_, is_audio)| !is_audio)
        {
            continue;
        }
        candidates.push(relative.clone());
    }

    let probed = stream::iter(candidates.iter().cloned())
        .map(|relative| async move {
            let title = swarm_media::probe::container_title(&root.join(&relative)).await;
            (relative, title)
        })
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;

    let mut owners = HashMap::new();
    let mut group_owners: HashMap<(String, String), HashSet<String>> = HashMap::new();
    for (relative, title) in probed {
        let Some(title) = title else {
            continue;
        };
        let matches: Vec<&String> = known_shows
            .iter()
            .filter(|show| metadata_title_names_show(&title, show))
            .collect();
        if matches.len() != 1 {
            continue;
        }
        let path = to_unix(&relative);
        let parts: Vec<&str> = path.split('/').collect();
        let group = (
            parts.first().unwrap_or(&"").to_ascii_lowercase(),
            parts.get(1).unwrap_or(&"").to_ascii_lowercase(),
        );
        owners.insert(path.to_ascii_lowercase(), matches[0].clone());
        group_owners.entry(group).or_default().insert(matches[0].clone());
    }
    for relative in candidates {
        let path = to_unix(&relative);
        if owners.contains_key(&path.to_ascii_lowercase()) {
            continue;
        }
        let parts: Vec<&str> = path.split('/').collect();
        let group = (
            parts.first().unwrap_or(&"").to_ascii_lowercase(),
            parts.get(1).unwrap_or(&"").to_ascii_lowercase(),
        );
        let Some(group_matches) = group_owners.get(&group) else {
            continue;
        };
        if group_matches.len() == 1 {
            owners.insert(
                path.to_ascii_lowercase(),
                group_matches.iter().next().expect("one owner").clone(),
            );
        }
    }
    owners
}

fn metadata_title_names_show(metadata_title: &str, show: &str) -> bool {
    let title = metadata_title.trim();
    title.len() >= show.len()
        && title
            .get(..show.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(show))
        && title
            .get(show.len()..)
            .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with([' ', ':', '-', '(']))
}

fn classify_for_reorganization(
    relative_path: &str,
    asset_type: MediaRootAssetType,
    known_shows: &[String],
    damaged_path_owners: &HashMap<String, String>,
) -> Option<Classified> {
    let generic = classify::classify(relative_path)?;
    if asset_type != MediaRootAssetType::Shows {
        return classify::classify_for_asset_type(relative_path, asset_type).or(Some(generic));
    }

    let top = relative_path.split('/').next()?;
    if let Some(owner) = damaged_path_owners.get(&relative_path.to_ascii_lowercase()) {
        let mut repaired = generic;
        let path = Path::new(relative_path);
        let stem = path.file_stem()?.to_string_lossy().trim().to_string();
        repaired.kind = MediaKind::Episode;
        repaired.title = stem.clone();
        repaired.show_title = Some(owner.clone());
        repaired.season = season_from_relative_path(relative_path).or(Some(0));
        repaired.episode = None;
        repaired.episode_end = None;
        repaired.extra_kind = Some(
            plex::PlexExtraKind::from_dir_name(top)
                .unwrap_or(plex::PlexExtraKind::Other)
                .slug(),
        );
        repaired.extra_title = Some(stem);
        repaired.extra_parent_title = None;
        repaired.extra_parent_dir = None;
        return Some(repaired);
    }

    let top_is_known_show = known_shows.iter().any(|show| show.eq_ignore_ascii_case(top));
    if top_is_known_show {
        return classify::classify_for_asset_type(relative_path, asset_type).or(Some(generic));
    }

    // A year-bearing folder is an actual movie misplaced in the Shows root,
    // not a TV extra. Likewise the common Dragon Ball `M01` movie notation.
    // Leave these as movies so the existing cross-root detector points them
    // at the configured Movies library instead of hiding them under a show.
    if contains_explicit_release_year(top) || looks_like_numbered_movie(top) {
        return Some(generic);
    }

    // A reserved Plex category is never itself a show. If metadata did not
    // identify a safe owner above, leave the item in place for review rather
    // than canonically preserving the broken `Featurettes/Season ...` root.
    if is_reserved_top_level(top) {
        return None;
    }

    let parent = known_shows
        .iter()
        .find_map(|show| split_known_show_extra(top, show).map(|suffix| (show, suffix)));
    if let Some((parent, suffix)) = parent {
        let mut repaired = classify::classify_for_asset_type(relative_path, asset_type)?;
        repaired.show_title = Some(parent.clone());
        repaired.season = season_from_relative_path(relative_path).or(Some(0));
        repaired.episode = None;
        repaired.episode_end = None;
        let extra_kind = infer_extra_kind(suffix);
        repaired.extra_kind = Some(extra_kind.slug());
        repaired.extra_title = Some(clean_bug_split_extra_title(suffix));
        repaired.extra_parent_title = None;
        repaired.extra_parent_dir = None;
        return Some(repaired);
    }

    if generic.kind == MediaKind::Episode {
        return classify::classify_for_asset_type(relative_path, asset_type).or(Some(generic));
    }
    None
}

fn split_known_show_extra<'a>(folder: &'a str, show: &str) -> Option<&'a str> {
    let prefix = folder.get(..show.len())?;
    if !prefix.eq_ignore_ascii_case(show) {
        return None;
    }
    let suffix = folder.get(show.len()..)?.trim();
    if let Some(suffix) = suffix.strip_prefix('-') {
        return Some(suffix.trim());
    }
    let lower = suffix.to_ascii_lowercase();
    [
        "side story",
        "ova",
        "special",
        "featurette",
        "behind the scenes",
    ]
        .iter()
        .any(|marker| lower.starts_with(marker))
        .then_some(suffix)
        .or_else(|| lower.contains("picture drama").then_some(suffix))
}

fn season_from_relative_path(relative_path: &str) -> Option<u32> {
    relative_path.split('/').find_map(|part| {
        let rest = part.trim().to_ascii_lowercase();
        let digits = rest.strip_prefix("season")?.trim_start();
        let digits: String = digits.chars().take_while(|c| c.is_ascii_digit()).collect();
        (!digits.is_empty()).then(|| digits.parse().ok()).flatten()
    })
}

fn contains_explicit_release_year(folder: &str) -> bool {
    folder
        .char_indices()
        .filter_map(|(index, _)| folder.get(index..index + 4))
        .any(|candidate| {
            candidate
                .parse::<u32>()
                .is_ok_and(|year| (1900..=2099).contains(&year))
        })
}

fn looks_like_numbered_movie(folder: &str) -> bool {
    folder.split(" - ").any(|part| {
        let upper = part.trim().to_ascii_uppercase();
        upper.strip_prefix('M')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn infer_extra_kind(title: &str) -> plex::PlexExtraKind {
    let lower = title.to_ascii_lowercase();
    if ["trailer", "promo", "tv spot", "sizzle reel"]
        .iter()
        .any(|token| lower.contains(token))
    {
        plex::PlexExtraKind::Trailers
    } else if ["interview", "answers your questions", "man-on-the-street", "voices of"]
        .iter()
        .any(|token| lower.contains(token))
    {
        plex::PlexExtraKind::Interviews
    } else if ["deleted", "alternate scene", "fake ending", "producer's cut", "extended"]
        .iter()
        .any(|token| lower.contains(token))
    {
        plex::PlexExtraKind::DeletedScenes
    } else if [
        "behind the scene", "making of", "gag reel", "music video", "live performance",
        "theme song", "clean opening", "clean ending", "singalong", "original cut", "nced",
        "ncop",
    ]
    .iter()
    .any(|token| lower.contains(token))
    {
        plex::PlexExtraKind::Featurettes
    } else {
        plex::PlexExtraKind::Other
    }
}

fn repair_season_bonus_filename(relative_path: &str, mut classified: Classified) -> Classified {
    if classified.kind != MediaKind::Episode || classified.extra_kind.is_some() {
        return classified;
    }
    let stem = Path::new(relative_path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = stem.to_ascii_lowercase();
    let is_bonus = [
        "deleted scene",
        "deleted cold open",
        "singalong",
        "original cut",
    ]
    .iter()
    .any(|marker| lower.contains(marker));
    if !is_bonus {
        return classified;
    }

    let show = classified.show_title.as_deref().unwrap_or_default();
    let marker = format!(
        "S{:02}E{:02}",
        classified.season.unwrap_or(0),
        classified.episode.unwrap_or(0)
    );
    let mut title = stem.as_str();
    loop {
        let before = title;
        if title
            .get(..show.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(show))
        {
            title = title[show.len()..].trim_start_matches([' ', '-', '_']);
        }
        if title
            .get(..marker.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&marker))
        {
            title = title[marker.len()..].trim_start_matches([' ', '-', '_']);
        }
        if title == before {
            break;
        }
    }

    classified.extra_kind = Some(infer_extra_kind(&stem).slug());
    classified.extra_title = Some(title.trim().to_string());
    classified.episode = None;
    classified.episode_end = None;
    classified
}

fn clean_bug_split_extra_title(suffix: &str) -> String {
    suffix
        .trim()
        .strip_suffix(" new")
        .unwrap_or(suffix.trim())
        .trim()
        .to_string()
}

/// Second pass over the walked file list (issue #298): every subtitle or
/// common-artwork-extension file not already carried along as a sidecar by
/// `find_sidecar_moves` above, whose base stem doesn't match *any* video
/// anywhere in the root — not just the ones a rename was proposed for —
/// gets proposed for a move into the `_orphaned/` holding folder, keeping
/// its original relative path underneath so it can never collide with
/// anything else already there. This is the on-disk shape of the leftover
/// `.vtt`/`.jpg` files a past manual rename abandoned in place: the video
/// they belonged to has since moved to its canonical folder under a
/// different name, so nothing today points at them and `classify` never
/// sees them as media to validate in the first place.
///
/// Matches on stem the same way `find_sidecar_moves` does: a subtitle's
/// base stem is taken after `parse_subtitle_name` peels any trailing
/// language/modifier token, exactly like matching a sidecar to its video at
/// scan time; an artwork file's base stem is compared as-is, since none of
/// this codebase's own artwork-writing conventions (see
/// `swarm_media::scan::recovered_artwork_kind`) name a file after a movie's
/// own stem directly — those already live under an `images/` sibling
/// folder, which is skipped entirely here so real scraped/manual artwork is
/// never mistaken for an orphan.
fn find_orphans(all_files: &[PathBuf], items: &[ReorgItem]) -> Vec<(String, String)> {
    let video_stems: HashSet<String> = all_files
        .iter()
        .filter_map(|relative| {
            let unix_relative = to_unix(relative);
            let (_, is_audio) = classify::media_extension(&unix_relative)?;
            if is_audio {
                return None;
            }
            Path::new(&unix_relative)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
        })
        .collect();

    let already_accounted: HashSet<&str> = items.iter().map(|i| i.from.as_str()).collect();

    let mut orphans = Vec::new();
    for relative in all_files {
        let unix_relative = to_unix(relative);
        if classify::media_extension(&unix_relative).is_some() {
            continue; // a video or audio file, not an orphan candidate
        }
        if in_images_dir(&unix_relative) || is_already_orphaned(&unix_relative) {
            continue;
        }
        if already_accounted.contains(unix_relative.as_str()) {
            continue;
        }
        let is_subtitle = subtitle_extension(&unix_relative).is_some();
        let is_artwork = !is_subtitle
            && unix_relative
                .rsplit('.')
                .next()
                .is_some_and(|ext| ORPHAN_ARTWORK_EXTS.contains(&ext.to_lowercase().as_str()));
        if !is_subtitle && !is_artwork {
            continue;
        }

        let Some(stem) = Path::new(&unix_relative).file_stem().map(|s| s.to_string_lossy().to_string()) else {
            continue;
        };
        let base_stem = if is_subtitle {
            parse_subtitle_name(&stem).base_stem.to_lowercase()
        } else {
            stem.to_lowercase()
        };
        if video_stems.contains(&base_stem) {
            continue; // still matches a video somewhere in the root
        }

        orphans.push((unix_relative.clone(), format!("{ORPHANED_FOLDER}/{unix_relative}")));
    }
    orphans
}

/// Finds loose movie subtitles whose old pre-reorganization filename no
/// longer exactly matches the canonical video stem. A normalized title is
/// used only when it identifies exactly one video in the entire root; that
/// uniqueness requirement prevents remakes and similarly named films from
/// being guessed. The original language/Whisper suffix is preserved.
fn find_relocated_movie_sidecars(
    all_files: &[PathBuf],
    items: &[ReorgItem],
) -> Vec<(String, String)> {
    let mut videos_by_title: HashMap<String, Vec<String>> = HashMap::new();
    for relative in all_files {
        let path = to_unix(relative);
        let Some((_, is_audio)) = classify::media_extension(&path) else {
            continue;
        };
        if is_audio {
            continue;
        }
        let Some(classified) = classify::classify(&path) else {
            continue;
        };
        let key = normalized_title_key(&classified.title);
        if !key.is_empty() {
            videos_by_title.entry(key).or_default().push(path);
        }
    }

    let already_accounted: HashSet<&str> = items.iter().map(|item| item.from.as_str()).collect();
    let mut moves = Vec::new();
    for relative in all_files {
        let from = to_unix(relative);
        if already_accounted.contains(from.as_str()) || is_already_orphaned(&from) {
            continue;
        }
        let Some(extension) = subtitle_extension(&from) else {
            continue;
        };
        let Some(stem) = Path::new(&from).file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        let parsed = parse_subtitle_name(stem);
        let synthetic_video = format!("{}.mkv", parsed.base_stem);
        let Some(sidecar_title) = classify::classify(&synthetic_video) else {
            continue;
        };
        let Some(matches) = videos_by_title.get(&normalized_title_key(&sidecar_title.title)) else {
            continue;
        };
        if matches.len() != 1 {
            continue;
        }
        let video = Path::new(&matches[0]);
        let Some(video_stem) = video.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        let suffix = stem.strip_prefix(&parsed.base_stem).unwrap_or("");
        let target = video
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(format!("{video_stem}{suffix}.{extension}"));
        let target = to_unix(&target);
        if target != from {
            moves.push((from, target));
        }
    }
    moves
}

fn normalized_title_key(title: &str) -> String {
    title
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn in_images_dir(relative: &str) -> bool {
    Path::new(relative)
        .components()
        .any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case("images"))
}

/// Carries server-managed artwork beside a media file when reorganization
/// changes that file's parent directory. The scraper stores these images in
/// a sibling `images/` directory. Restoring archived metadata remaps that
/// directory to the media file's new parent, so leaving the bytes behind
/// creates a populated-but-broken database reference.
///
/// Video artwork is per-file and therefore matched by the sanitized source
/// stem used by `scrape::artwork::save_artwork`. Music artwork is shared by
/// an album, so every image in the source album's `images/` directory rides
/// along; the planner's source/target de-duplication makes repeated tracks
/// from the same album harmless.
fn find_managed_artwork_moves(
    files: &[PathBuf],
    media_from: &str,
    media_to: &str,
    is_audio: bool,
) -> Vec<(String, String)> {
    let from = Path::new(media_from);
    let to = Path::new(media_to);
    let (Some(from_parent), Some(to_parent)) = (from.parent(), to.parent()) else {
        return Vec::new();
    };
    if from_parent == to_parent {
        return Vec::new();
    }
    let source_images = from_parent.join("images");
    let video_prefix = from
        .file_stem()
        .map(|stem| {
            format!(
                "{}-tmdb-",
                swarm_media::scrape::artwork::sanitize_stem(&stem.to_string_lossy())
            )
        })
        .unwrap_or_default();

    files
        .iter()
        .filter_map(|relative| {
            let parent = relative.parent()?;
            if parent != source_images {
                return None;
            }
            let file_name = relative.file_name()?.to_string_lossy();
            let extension = relative.extension()?.to_string_lossy().to_ascii_lowercase();
            if !ORPHAN_ARTWORK_EXTS.contains(&extension.as_str())
                || (!is_audio && !file_name.starts_with(&video_prefix))
            {
                return None;
            }
            Some((
                to_unix(relative),
                to_unix(&to_parent.join("images").join(file_name.as_ref())),
            ))
        })
        .collect()
}

fn is_already_orphaned(relative: &str) -> bool {
    relative == ORPHANED_FOLDER || relative.starts_with(&format!("{ORPHANED_FOLDER}/"))
}

/// Backfills a movie's missing release year from TMDb before the canonical
/// path is computed (issue #297). Only ever touches a `Classified` that
/// already has a non-empty movie title and no year — TV episodes and
/// already-yeared movies pass through untouched. A `None` result from the
/// lookup (no API key configured, no match, or an ambiguous/low-confidence
/// match — see `TmdbClient::confident_movie_year`) leaves the file exactly
/// as `classify`/AI left it, so it falls back to today's bare-title
/// behavior rather than ever guessing a year.
async fn fill_missing_movie_year(
    classified: Classified,
    tmdb: Option<&TmdbClient>,
    cache: &mut HashMap<String, Option<u32>>,
) -> (Classified, Option<&'static str>) {
    if classified.kind != MediaKind::Movie || classified.year.is_some() || classified.title.trim().is_empty() {
        return (classified, None);
    }
    let Some(client) = tmdb else {
        return (classified, None);
    };
    let cache_key = tmdb_movie_year_cache_key(&classified.title);
    let resolved = if let Some(year) = cache.get(&cache_key) {
        Ok(*year)
    } else {
        let result = client.confident_movie_year(&classified.title).await;
        if let Ok(year) = result {
            cache.insert(cache_key, year);
        }
        result
    };
    match resolved {
        Ok(Some(year)) => (
            Classified {
                year: Some(year),
                ..classified
            },
            Some("tmdb"),
        ),
        _ => (classified, None),
    }
}

fn tmdb_movie_year_cache_key(title: &str) -> String {
    let normalized: String = title
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    // Version the semantics in the key so a future confidence-algorithm
    // change naturally bypasses older positive and negative resolutions.
    format!("confident-v2:{normalized}")
}

async fn prefetch_movie_years(
    files: &[PathBuf],
    asset_type: MediaRootAssetType,
    known_show_roots: &[String],
    damaged_path_owners: &HashMap<String, String>,
    tmdb: Option<&TmdbClient>,
    cache: &mut HashMap<String, Option<u32>>,
) {
    let Some(client) = tmdb else {
        return;
    };
    let mut pending = HashMap::new();
    for relative in files {
        let path = to_unix(relative);
        let Some((_, is_audio)) = classify::media_extension(&path) else {
            continue;
        };
        if is_audio || asset_type == MediaRootAssetType::Music {
            continue;
        }
        let Some(classified) = classify_for_reorganization(
            &path,
            asset_type,
            known_show_roots,
            damaged_path_owners,
        ) else {
            continue;
        };
        let classified = repair_season_bonus_filename(&path, classified);
        if classified.kind != MediaKind::Movie
            || classified.year.is_some()
            || classified.title.trim().is_empty()
        {
            continue;
        }
        let key = tmdb_movie_year_cache_key(&classified.title);
        if !cache.contains_key(&key) {
            pending.entry(key).or_insert(classified.title);
        }
    }

    let resolutions = stream::iter(pending)
        .map(|(key, title)| async move { (key, client.confident_movie_year(&title).await) })
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    for (key, result) in resolutions {
        if let Ok(year) = result {
            cache.insert(key, year);
        }
    }
}

/// Proposes a canonical `Artist/Album/NN - Track.ext` move for one audio
/// file (issue #300). No AI and no TMDb here: `classify` already resolves
/// artist/album from the folder chain, seeing straight through the
/// intermediate "category" grouping folders (`Album`, `Compilation`, …)
/// some libraries insert one level below the artist — the only gap left is
/// a track sitting loose directly under the artist folder with no album
/// folder at all, which `fill_missing_track_album` closes from the file's
/// own embedded tags. Returns `None` when the file is already at its
/// canonical path, or when no album can be determined either way — this
/// case is genuinely ambiguous, so the file is left out of the plan rather
/// than the album being guessed at.
async fn plan_track(
    root: &Path,
    relative: &str,
    ext: &'static str,
    planned_targets: &mut HashSet<String>,
) -> Option<ReorgItem> {
    let classified = classify::classify(relative)?;
    let classified = fill_missing_track_album(root, relative, classified).await;
    let canonical = canonical_track_path(&classified, ext)?;
    if canonical == relative {
        return None;
    }
    let (to, kind, conflict) = resolve_destination(root, relative, &canonical, "track", planned_targets).await;
    Some(ReorgItem {
        from: relative.to_string(),
        to,
        kind,
        destination_root_label: None,
        ai_assisted: false,
        year_source: None,
        conflict,
    })
}

/// Fills in a loose track's missing album from its own embedded tags (issue
/// #300) — the same `swarm_media::tags::read_tags` the scanner's cataloging
/// path (`swarm_media::scan`) already reads for the exact same purpose, run
/// in `spawn_blocking` for the same reason every other tag/fingerprint read
/// in this codebase is: synchronous std::fs I/O that can be a slow SMB/NFS
/// round trip sharing a worker thread with request handling. Only ever
/// touches a `Classified` that has no album at all; a track that already
/// has one (from an `Artist/Album/...` folder chain) passes through
/// untouched. No usable tag, or no tags at all, leaves the album unset —
/// `canonical_track_path` then refuses to propose a move for it.
async fn fill_missing_track_album(root: &Path, relative: &str, classified: Classified) -> Classified {
    if classified.kind != MediaKind::Track || classified.album.as_deref().is_some_and(|a| !a.trim().is_empty()) {
        return classified;
    }
    let path = root.join(relative);
    let tag = tokio::task::spawn_blocking(move || swarm_media::tags::read_tags(&path))
        .await
        .unwrap_or(None);
    match tag.and_then(|t| t.album) {
        Some(album) if !album.trim().is_empty() => Classified {
            album: Some(album),
            ..classified
        },
        _ => classified,
    }
}

/// The canonical on-disk shape for a track — `Artist/Album/NN - Track.ext`,
/// matching the naming `crate::plex::validate_media_file` already expects
/// for `MediaKind::Track` and the `Artist/Album/Track` convention
/// `docs/PLEX_COMPATIBILITY_AUDIT.md` checks against. `None` when either
/// artist or album is still missing after `fill_missing_track_album` — see
/// `plan_track`.
fn canonical_track_path(c: &Classified, ext: &str) -> Option<String> {
    let artist = c.artist.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    let album = c.album.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    let title = sanitize(&c.title);
    let file_name = match (c.disc_number, c.track_number) {
        (Some(disc), Some(track)) => format!("{disc}{track:02} - {title}.{ext}"),
        (_, Some(track)) => format!("{track:02} - {title}.{ext}"),
        (_, None) => format!("{title}.{ext}"),
    };
    let folder = |title: &str| folder_name(sanitize(title), cfg!(windows));
    Some(format!("{}/{}/{file_name}", folder(artist), folder(album)))
}

/// Resolves what a proposed `source -> target` move should actually become
/// once what's already on disk (and what this plan has already claimed) is
/// accounted for. Returns the item's final `to`, `kind`, and `conflict` —
/// `kind` stays `default_kind` unless the destination turns out to be a
/// confirmed content duplicate (issue #299), in which case it becomes
/// `"duplicate"` and `to` is redirected into `DUPLICATES_FOLDER`. A
/// different-content collision is preserved as an alternate version beside
/// the canonical file; it is never overwritten and no obsolete season
/// folder has to remain solely because two encodes share an episode number.
async fn resolve_destination(
    root: &Path,
    source: &str,
    target: &str,
    default_kind: &'static str,
    planned_targets: &mut HashSet<String>,
) -> (String, &'static str, Option<String>) {
    let dest_path = root.join(target);
    if dest_path.exists() {
        if swarm_media::roots::is_same_path(&root.join(source), &dest_path) {
            return already_in_place(source, default_kind, planned_targets);
        }
        if files_are_identical(root.join(source), dest_path).await {
            return duplicate_destination(source, planned_targets);
        }
        return alternate_destination(root, source, target, default_kind, planned_targets);
    }
    if !planned_targets.insert(target.to_string()) {
        return alternate_destination(root, source, target, default_kind, planned_targets);
    }
    (target.to_string(), default_kind, None)
}

/// Movie collisions are ambiguous: two files classifying to the same title
/// and year might be editions, disc parts, stale copies, or bad matches.
/// Never invent `Movie - Source 7.ext` names for them. A byte-identical file
/// is still safely quarantined as a duplicate; differing content stays put
/// as an explicit conflict for review.
async fn resolve_movie_destination(
    root: &Path,
    source: &str,
    target: &str,
    default_kind: &'static str,
    planned_targets: &mut HashSet<String>,
) -> (String, &'static str, Option<String>) {
    let destination = root.join(target);
    if destination.exists() {
        if swarm_media::roots::is_same_path(&root.join(source), &destination) {
            return already_in_place(source, default_kind, planned_targets);
        }
        if files_are_identical(root.join(source), destination).await {
            return duplicate_destination(source, planned_targets);
        }
        return (
            target.to_string(),
            default_kind,
            Some("another, different movie file already occupies this title and year; left in place for review".to_string()),
        );
    }
    if !planned_targets.insert(target.to_string()) {
        return (
            target.to_string(),
            default_kind,
            Some("another movie in this scan resolves to the same title and year; left in place for review".to_string()),
        );
    }
    (target.to_string(), default_kind, None)
}

async fn resolve_cross_root_destination(
    source_root: &Path,
    destination_root: &Path,
    destination_root_label: &str,
    source: &str,
    target: &str,
    default_kind: &'static str,
    planned_targets: &mut HashSet<String>,
) -> (String, &'static str, Option<String>, Option<String>) {
    let dest_path = destination_root.join(target);
    if dest_path.exists() {
        if files_are_identical(source_root.join(source), dest_path).await {
            let (to, kind, conflict) = duplicate_destination(source, planned_targets);
            return (to, kind, None, conflict);
        }
        let (to, kind, conflict) = alternate_destination(
            destination_root,
            source,
            target,
            default_kind,
            planned_targets,
        );
        return (to, kind, Some(destination_root_label.to_string()), conflict);
    }
    if !planned_targets.insert(target.to_string()) {
        let (to, kind, conflict) = alternate_destination(
            destination_root,
            source,
            target,
            default_kind,
            planned_targets,
        );
        return (to, kind, Some(destination_root_label.to_string()), conflict);
    }
    (
        target.to_string(),
        default_kind,
        Some(destination_root_label.to_string()),
        None,
    )
}

async fn resolve_cross_root_movie_destination(
    source_root: &Path,
    destination_root: &Path,
    destination_root_label: &str,
    source: &str,
    target: &str,
    default_kind: &'static str,
    planned_targets: &mut HashSet<String>,
) -> (String, &'static str, Option<String>, Option<String>) {
    let destination = destination_root.join(target);
    if destination.exists() {
        if files_are_identical(source_root.join(source), destination).await {
            let (to, kind, conflict) = duplicate_destination(source, planned_targets);
            return (to, kind, None, conflict);
        }
        return (
            target.to_string(),
            default_kind,
            Some(destination_root_label.to_string()),
            Some("another, different movie file already occupies this title and year; left in place for review".to_string()),
        );
    }
    if !planned_targets.insert(target.to_string()) {
        return (
            target.to_string(),
            default_kind,
            Some(destination_root_label.to_string()),
            Some("another movie in this scan resolves to the same title and year; left in place for review".to_string()),
        );
    }
    (
        target.to_string(),
        default_kind,
        Some(destination_root_label.to_string()),
        None,
    )
}

fn alternate_destination(
    root: &Path,
    source: &str,
    target: &str,
    kind: &'static str,
    planned_targets: &mut HashSet<String>,
) -> (String, &'static str, Option<String>) {
    let target_path = Path::new(target);
    let parent = target_path.parent().unwrap_or_else(|| Path::new(""));
    let canonical_stem = target_path.file_stem().map_or_else(
        || "alternate".to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let source_stem = Path::new(source)
        .file_stem()
        .map(|stem| sanitize(&stem.to_string_lossy()))
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "alternate".to_string());
    let extension = target_path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    for suffix in 1..=10_000 {
        let label = if suffix == 1 {
            source_stem.clone()
        } else {
            format!("{source_stem} {suffix}")
        };
        let candidate = to_unix(&parent.join(format!("{canonical_stem} - {label}{extension}")));
        if !root.join(&candidate).exists() && planned_targets.insert(candidate.clone()) {
            return (candidate, kind, None);
        }
    }
    (
        target.to_string(),
        kind,
        Some("could not choose a unique alternate destination without overwriting".to_string()),
    )
}

/// The target is the source itself, spelled differently (`heat` and `Heat` on a
/// disk that ignores case). Renaming the file cannot fix the spelling of its
/// folder, so it stays where it is; `drop_items_in_place` takes the item out.
fn already_in_place(
    source: &str,
    kind: &'static str,
    planned_targets: &mut HashSet<String>,
) -> (String, &'static str, Option<String>) {
    planned_targets.insert(source.to_string());
    (source.to_string(), kind, None)
}

fn drop_items_in_place(items: &mut Vec<ReorgItem>) {
    items.retain(|item| item.destination_root_label.is_some() || item.from != item.to);
}

/// Redirects a confirmed duplicate's source into `_duplicates/<original
/// relative path>` (issue #299), preserving its original scene-release name
/// so it stays traceable back to `_cleanup_leftovers/`-style source
/// folders. Still registered in `planned_targets` so two distinct sources
/// can never collide on the same `_duplicates/` path.
fn duplicate_destination(source: &str, planned_targets: &mut HashSet<String>) -> (String, &'static str, Option<String>) {
    let target = format!("{DUPLICATES_FOLDER}/{source}");
    let conflict = if !planned_targets.insert(target.clone()) {
        Some("likely a duplicate — another item in this plan already targets this path".to_string())
    } else {
        None
    };
    (target, "duplicate", conflict)
}

/// Compares two files by content fingerprint (issue #299) — the same
/// `swarm_core::fingerprint` tool already used at scale to find and safely
/// delete duplicate `library_entries` rows in this exact library: content-
/// based, path-independent, negligible collision probability. Run in
/// `spawn_blocking` like every other fingerprint read in this codebase (see
/// `swarm_media::scan`): this is synchronous std::fs I/O that can be a slow
/// SMB/NFS round trip and shares a worker thread with request handling. Any
/// I/O error (permissions, a file that vanished mid-scan) is treated as
/// "not identical" — falls back to today's plain-conflict behavior rather
/// than ever guessing.
async fn files_are_identical(a: PathBuf, b: PathBuf) -> bool {
    tokio::task::spawn_blocking(move || -> std::io::Result<bool> {
        if std::fs::metadata(&a)?.len() != std::fs::metadata(&b)?.len() {
            return Ok(false);
        }
        let fp_a = swarm_core::fingerprint::fingerprint_file(&a)?;
        let fp_b = swarm_core::fingerprint::fingerprint_file(&b)?;
        Ok(fp_a == fp_b)
    })
    .await
    .unwrap_or(Ok(false))
    .unwrap_or(false)
}

fn is_confident(c: &Classified) -> bool {
    match c.kind {
        // A release year is optional identity enrichment, not evidence that
        // the deterministic filename parser failed. TMDb handles that field;
        // sending an otherwise complete movie through AI only adds latency
        // and can rewrite capitalization or punctuation inconsistently.
        MediaKind::Movie => !c.title.trim().is_empty(),
        MediaKind::Episode => {
            c.show_title.as_deref().is_some_and(|s| !s.trim().is_empty())
                && c.season.is_some()
                && (c.episode.is_some()
                    || (c.extra_kind.is_some()
                        && c.extra_title.as_deref().is_some_and(|title| !title.trim().is_empty())))
        }
        MediaKind::Track => false,
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        // A tag can hold a line break, which Windows does not allow in a name.
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// A sanitized title as the name of a folder. Windows removes dots and spaces
/// from the end of one, so `R.E.M.` would never match its own planned path, and
/// it reserves a few device names. Other systems keep the title as it is.
fn folder_name(title: String, windows: bool) -> String {
    if !windows {
        return title;
    }
    let title = title.trim_end_matches(['.', ' ']);
    let (base, rest) = title.split_at(title.find('.').unwrap_or(title.len()));
    let device = base.trim_end().to_ascii_uppercase();
    let numbered = |prefix: &str| {
        device.strip_prefix(prefix).is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
    };
    if matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        format!("{base}_{rest}")
    } else {
        title.to_string()
    }
}

fn canonical_video_path(c: &Classified, ext: &str) -> String {
    match c.kind {
        MediaKind::Movie => {
            let title = sanitize(&c.title);
            let name = match c.year {
                Some(year) => format!("{title} ({year})"),
                None => title,
            };
            let name = folder_name(name, cfg!(windows));
            format!("{name}/{name}.{ext}")
        }
        MediaKind::Episode => {
            let show = sanitize(c.show_title.as_deref().unwrap_or("Unknown Show"));
            let show = folder_name(show, cfg!(windows));
            if let (Some(kind), Some(title)) = (c.extra_kind, c.extra_title.as_deref()) {
                let category = extra_directory(kind);
                let title = sanitize(title);
                return if c.season.unwrap_or(0) > 0 {
                    let season = c.season.unwrap_or(1);
                    format!("{show}/Season {season:02}/{category}/{title}.{ext}")
                } else {
                    format!("{show}/{category}/{title}.{ext}")
                };
            }
            let season = c.season.unwrap_or(1);
            let episode = c.episode.unwrap_or(0);
            format!("{show}/Season {season:02}/{show} - S{season:02}E{episode:02}.{ext}")
        }
        MediaKind::Track => String::new(),
    }
}

fn extra_directory(slug: &str) -> &'static str {
    match slug {
        "behindTheScenes" => "Behind The Scenes",
        "deletedScene" => "Deleted Scenes",
        "featurette" => "Featurettes",
        "interview" => "Interviews",
        "scene" => "Scenes",
        "short" => "Shorts",
        "trailer" => "Trailers",
        _ => "Other",
    }
}

#[derive(serde::Deserialize)]
struct AiClassifyGuess {
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    show_title: Option<String>,
    #[serde(default)]
    year: Option<u32>,
    #[serde(default)]
    season: Option<u32>,
    #[serde(default)]
    episode: Option<u32>,
}

async fn guess_with_ai(client: &AiClient, relative_path: &str) -> Option<Classified> {
    let system = "You help organize a personal movie/TV library from messy filenames. \
        Reply with ONLY a JSON object, no prose, no code fences.";
    let user = format!(
        "File path: \"{relative_path}\"\n\n\
        Reply with a JSON object exactly like \
        {{\"kind\": \"movie\", \"title\": \"<canonical movie title>\", \"year\": <release year or null>}} \
        or {{\"kind\": \"episode\", \"show_title\": \"<canonical show title>\", \"season\": <season number>, \
        \"episode\": <episode number>, \"year\": <show's release year or null>}}. \
        Make a best-effort identification for every supplied video; do not omit a file merely because its year is missing. \
        Only reply {{\"kind\": null}} when neither a movie title nor a TV show/season/episode can reasonably be derived."
    );
    let reply = client.complete(system, &user).await.ok()?;
    let guess: AiClassifyGuess = crate::ai::parse_json_object(&reply)?;
    match guess.kind.as_deref() {
        Some("movie") if guess.title.as_deref().is_some_and(|t| !t.trim().is_empty()) => Some(Classified {
            kind: MediaKind::Movie,
            title: guess.title.unwrap_or_default(),
            artist: None,
            album: None,
            track_number: None,
            disc_number: None,
            show_title: None,
            season: None,
            episode: None,
            year: guess.year,
            episode_end: None,
            plex_guid: None,
            edition: None,
            extra_kind: None,
            extra_title: None,
            extra_parent_title: None,
            extra_parent_dir: None,
            extra_relative_path: None,
            extra_category_path: None,
        }),
        Some("episode")
            if guess.show_title.as_deref().is_some_and(|s| !s.trim().is_empty())
                && guess.season.is_some()
                && guess.episode.is_some() =>
        {
            Some(Classified {
                kind: MediaKind::Episode,
                title: guess.show_title.clone().unwrap_or_default(),
                artist: None,
                album: None,
                track_number: None,
                disc_number: None,
                show_title: guess.show_title,
                season: guess.season,
                episode: guess.episode,
                year: guess.year,
                episode_end: None,
                plex_guid: None,
                edition: None,
                extra_kind: None,
                extra_title: None,
                extra_parent_title: None,
                extra_parent_dir: None,
                extra_relative_path: None,
                extra_category_path: None,
            })
        }
        _ => None,
    }
}

/// Finds subtitle sidecars (same directory, or a `Subs`/`Subtitles`
/// subfolder of it) whose base stem — after peeling any trailing
/// language/modifier token, same rule `swarm_media::subtitles` uses to
/// match sidecars to videos at scan time — matches the video's own stem.
/// Every match found is proposed to move alongside the video, keeping its
/// language suffix, so it keeps matching after the move.
fn find_sidecar_moves(root: &Path, video_relative: &str, video_target: &str) -> Vec<(String, String)> {
    let mut moves = Vec::new();
    let video_path = Path::new(video_relative);
    let dir = video_path.parent().unwrap_or_else(|| Path::new(""));
    let Some(video_stem) = video_path.file_stem().map(|s| s.to_string_lossy().to_lowercase()) else {
        return moves;
    };
    let target_path = Path::new(video_target);
    let target_dir = target_path.parent().unwrap_or_else(|| Path::new(""));
    let Some(target_stem) = target_path.file_stem().map(|s| s.to_string_lossy().to_string()) else {
        return moves;
    };

    for candidate_dir in [dir.to_path_buf(), dir.join("Subs"), dir.join("Subtitles")] {
        let abs_dir = root.join(&candidate_dir);
        let Ok(read_dir) = std::fs::read_dir(&abs_dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(sub_ext) = subtitle_extension(file_name) else {
                continue;
            };
            let stem = file_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(file_name);
            let parsed = parse_subtitle_name(stem);
            if parsed.base_stem.to_lowercase() != video_stem {
                continue;
            }
            let sub_relative = to_unix(&candidate_dir.join(file_name));
            let lang_suffix = parsed.language.as_deref().map(|l| format!(".{l}")).unwrap_or_default();
            let sub_target = to_unix(&target_dir.join(format!("{target_stem}{lang_suffix}.{sub_ext}")));
            moves.push((sub_relative, sub_target));
        }
    }
    moves
}

/// Recursively collects every file under `dir` (relative to `root`), leaving
/// out hidden files (a Mac puts a `._Movie.mkv` beside `Movie.mkv` on some
/// drives) and never descending into a folder of the operating system (see
/// `is_system_folder`), a dot-prefixed directory or, at the root's own top
/// level, a reserved containment folder (`_orphaned`, `_duplicates`,
/// `_cleanup`, `_cleanup_leftovers`, or any other `_`-prefixed holding
/// folder — see `is_reserved_top_level` — issue #319: a rescan must never
/// re-propose files this tool, or an earlier one-off migration, already
/// moved out of the way).
fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        if file_type.is_dir() {
            if swarm_media::roots::is_system_folder(&name) || (dir == root && name.starts_with('_')) {
                continue;
            }
            walk(root, &path, out)?;
        } else if file_type.is_file() {
            if let Ok(relative) = path.strip_prefix(root) {
                out.push(relative.to_path_buf());
            }
        }
    }
    Ok(())
}

fn to_unix(path: &Path) -> String {
    let path = path.to_string_lossy();
    // Elsewhere a backslash is an ordinary character in a file name.
    if cfg!(windows) { path.replace('\\', "/") } else { path.into_owned() }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMove {
    pub from: String,
    pub to: String,
    pub destination_root_label: Option<String>,
}

#[derive(Debug, Default)]
pub struct ApplyOutcome {
    pub applied: u32,
    pub skipped: u32,
    pub errors: Vec<String>,
    /// Exact journal of moves that succeeded. A plan can be partially
    /// applied, so undo must never infer this list from the original plan.
    pub applied_moves: Vec<AppliedMove>,
}

/// Applies every non-conflicting item by `fs::rename` — never a copy+delete
/// fallback, so a failed or partial move can never cost the source file.
/// Empty source directories are removed after their last file moves, but no
/// file is deleted. Re-checks existence right before each move (the plan may
/// be stale by the time a user approves it) rather than trusting the
/// scan-time snapshot.
pub fn apply_plan(root: &Path, items: &[ReorgItem]) -> ApplyOutcome {
    apply_plan_with_roots(root, &HashMap::new(), items)
}

pub fn apply_plan_with_roots(
    root: &Path,
    destination_roots: &HashMap<String, PathBuf>,
    items: &[ReorgItem],
) -> ApplyOutcome {
    let mut outcome = ApplyOutcome::default();
    let mut source_parents = Vec::new();
    for item in items {
        if let Some(reason) = &item.conflict {
            outcome.skipped += 1;
            outcome.errors.push(format!("{}: skipped ({reason})", item.from));
            continue;
        }
        let from = root.join(&item.from);
        let destination_root = match item.destination_root_label.as_deref() {
            Some(label) => match destination_roots.get(label) {
                Some(path) => path,
                None => {
                    outcome.skipped += 1;
                    outcome.errors.push(format!(
                        "{}: destination root \"{label}\" is no longer configured, skipped",
                        item.from
                    ));
                    continue;
                }
            },
            None => root,
        };
        let to = destination_root.join(&item.to);
        if !from.exists() {
            outcome.skipped += 1;
            outcome.errors.push(format!("{}: source no longer exists, skipped", item.from));
            continue;
        }
        if to.exists() {
            outcome.skipped += 1;
            outcome.errors.push(format!("{}: destination now exists, skipped", item.to));
            continue;
        }
        if let Some(parent) = to.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                outcome.skipped += 1;
                outcome
                    .errors
                    .push(format!("{}: could not create destination folder ({error}), skipped", item.to));
                continue;
            }
        }
        match std::fs::rename(&from, &to) {
            Ok(()) => {
                outcome.applied += 1;
                outcome.applied_moves.push(AppliedMove {
                    from: item.from.clone(),
                    to: item.to.clone(),
                    destination_root_label: item.destination_root_label.clone(),
                });
                if let Some(parent) = from.parent() {
                    source_parents.push(parent.to_path_buf());
                }
            }
            Err(error) => {
                outcome.skipped += 1;
                outcome.errors.push(format!("{}: move failed ({error}), left in place", item.from));
            }
        }
    }
    remove_empty_source_dirs(root, &source_parents);
    if outcome.applied > 0 {
        remove_empty_directory_trees(root, root);
    }
    outcome
}

/// Reverses only the moves that actually succeeded, in reverse order.
/// Existing original paths are never overwritten; when one has reappeared,
/// the moved file remains at its reorganized path and is reported as skipped.
pub fn undo_plan(root: &Path, applied_moves: &[AppliedMove]) -> ApplyOutcome {
    undo_plan_with_roots(root, &HashMap::new(), applied_moves)
}

pub fn undo_plan_with_roots(
    root: &Path,
    destination_roots: &HashMap<String, PathBuf>,
    applied_moves: &[AppliedMove],
) -> ApplyOutcome {
    let mut outcome = ApplyOutcome::default();
    let mut source_parents: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    for applied in applied_moves.iter().rev() {
        let destination_root = match applied.destination_root_label.as_deref() {
            Some(label) => match destination_roots.get(label) {
                Some(path) => path,
                None => {
                    outcome.skipped += 1;
                    outcome.errors.push(format!(
                        "{}: destination root \"{label}\" is no longer configured, skipped",
                        applied.to
                    ));
                    continue;
                }
            },
            None => root,
        };
        let from = destination_root.join(&applied.to);
        let to = root.join(&applied.from);
        if !from.exists() {
            outcome.skipped += 1;
            outcome.errors.push(format!(
                "{}: reorganized file no longer exists, skipped",
                applied.to
            ));
            continue;
        }
        if to.exists() {
            outcome.skipped += 1;
            outcome.errors.push(format!(
                "{}: original path now exists, skipped to avoid overwrite",
                applied.from
            ));
            continue;
        }
        if let Some(parent) = to.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                outcome.skipped += 1;
                outcome.errors.push(format!(
                    "{}: could not recreate original folder ({error}), skipped",
                    applied.from
                ));
                continue;
            }
        }
        match std::fs::rename(&from, &to) {
            Ok(()) => {
                outcome.applied += 1;
                outcome.applied_moves.push(AppliedMove {
                    from: applied.to.clone(),
                    to: applied.from.clone(),
                    destination_root_label: applied.destination_root_label.clone(),
                });
                if let Some(parent) = from.parent() {
                    source_parents
                        .entry(destination_root.to_path_buf())
                        .or_default()
                        .push(parent.to_path_buf());
                }
            }
            Err(error) => {
                outcome.skipped += 1;
                outcome.errors.push(format!(
                    "{}: undo failed ({error}), left at reorganized path",
                    applied.to
                ));
            }
        }
    }
    for (source_root, parents) in source_parents {
        remove_empty_source_dirs(&source_root, &parents);
    }
    outcome
}

fn remove_empty_source_dirs(root: &Path, starts: &[PathBuf]) {
    let mut candidates = HashSet::new();
    for start in starts {
        let mut current = Some(start.as_path());
        while let Some(dir) = current {
            if dir == root || !dir.starts_with(root) {
                break;
            }
            candidates.insert(dir.to_path_buf());
            current = dir.parent();
        }
    }
    let mut candidates: Vec<PathBuf> = candidates.into_iter().collect();
    candidates.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for dir in candidates {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Removes empty directory trees left by an earlier partial run. Only
/// `remove_dir` is used, so a directory containing any file, symlink, or
/// unreadable entry is preserved. The configured media root itself is never
/// removed.
fn remove_empty_directory_trees(root: &Path, directory: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    let mut empty = true;
    for entry in entries {
        let Ok(entry) = entry else {
            empty = false;
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            empty = false;
            continue;
        };
        if file_type.is_dir() {
            if swarm_media::roots::is_system_folder(&entry.file_name().to_string_lossy())
                || !remove_empty_directory_trees(root, &entry.path())
            {
                empty = false;
            }
        } else {
            empty = false;
        }
    }
    if empty && directory != root {
        std::fs::remove_dir(directory).is_ok()
    } else {
        false
    }
}

// ---- Scan & scrape assist renames (issue #494) ------------------------------
//
// The AI tab's scan assist identifies an unmatched file (AI guess confirmed
// against TMDb) and can then propose renaming it — and, through the
// canonical path, its show/season/movie folders — to the Plex-compatible
// layout the rest of this module already produces. These helpers never touch
// the disk: they build an ordinary `ReorgPlan` that goes through the same
// review → approve → journaled apply → undo flow as a cleanup scan.

/// A confident identity for one file, for [`plan_assist_renames`].
#[derive(Debug, Clone)]
pub struct AssistRename {
    /// Path relative to the *source* root, forward-slashed.
    pub from: String,
    /// `MediaKind::Movie` or `MediaKind::Episode`; see [`movie_identity`]
    /// and [`episode_identity`].
    pub identity: Classified,
}

fn blank_identity(kind: MediaKind, title: String) -> Classified {
    Classified {
        kind,
        title,
        artist: None,
        album: None,
        track_number: None,
        disc_number: None,
        show_title: None,
        season: None,
        episode: None,
        year: None,
        episode_end: None,
        plex_guid: None,
        edition: None,
        extra_kind: None,
        extra_title: None,
        extra_parent_title: None,
        extra_parent_dir: None,
        extra_relative_path: None,
        extra_category_path: None,
    }
}

pub fn movie_identity(title: &str, year: Option<u32>) -> Classified {
    let mut identity = blank_identity(MediaKind::Movie, title.to_string());
    identity.year = year;
    identity
}

pub fn episode_identity(show: &str, season: u32, episode: u32) -> Classified {
    let mut identity = blank_identity(MediaKind::Episode, show.to_string());
    identity.show_title = Some(show.to_string());
    identity.season = Some(season);
    identity.episode = Some(episode);
    identity
}

/// Every segment must be an ordinary, non-hidden name: titles come from
/// AI/TMDb text, so a title such as `..` must never become a path that
/// escapes the media root or lands in a hidden folder.
fn is_safe_relative_target(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|segment| {
            let trimmed = segment.trim();
            !trimmed.is_empty()
                && !trimmed.starts_with('.')
                && trimmed == segment
                && !segment.chars().any(char::is_control)
        })
}

/// The canonical path `identity` should live at, for a file currently at
/// `from` (only its extension is used). `None` when the file is not a
/// video, the identity is incomplete, the result would be unsafe, or the
/// file is already there.
pub fn assist_rename_target(from: &str, identity: &Classified) -> Option<String> {
    let (ext, is_audio) = classify::media_extension(from)?;
    if is_audio {
        return None;
    }
    match identity.kind {
        MediaKind::Movie if !identity.title.trim().is_empty() => {}
        MediaKind::Episode
            if identity.show_title.as_deref().is_some_and(|show| !show.trim().is_empty())
                && identity.season.is_some()
                && identity.episode.is_some() => {}
        _ => return None,
    }
    let target = canonical_video_path(identity, ext);
    (is_safe_relative_target(&target) && target != from).then_some(target)
}

/// Builds a reviewable plan renaming each `renames` file (plus its subtitle
/// sidecars) to its canonical path. `destination` is `Some((label, path))`
/// when the files belong in a different configured root (a TV episode
/// sitting in a Movies library, say); `None` renames within `source_root`.
/// Same collision rules as a cleanup scan: a different movie already at the
/// target is a conflict, a byte-identical file is a duplicate, and nothing
/// is ever overwritten.
pub async fn plan_assist_renames(
    root_label: &str,
    source_root: &Path,
    destination: Option<(&str, &Path)>,
    renames: &[AssistRename],
) -> ReorgPlan {
    let mut items = Vec::new();
    let mut planned_targets = HashSet::new();
    for rename in renames {
        let Some(canonical) = assist_rename_target(&rename.from, &rename.identity) else {
            continue;
        };
        let is_movie = rename.identity.kind == MediaKind::Movie;
        let (to, kind, target_root_label, conflict) = match destination {
            Some((label, destination_root)) if is_movie => {
                resolve_cross_root_movie_destination(
                    source_root, destination_root, label, &rename.from, &canonical, "video", &mut planned_targets,
                )
                .await
            }
            Some((label, destination_root)) => {
                resolve_cross_root_destination(
                    source_root, destination_root, label, &rename.from, &canonical, "video", &mut planned_targets,
                )
                .await
            }
            None => {
                let (to, kind, conflict) = if is_movie {
                    resolve_movie_destination(source_root, &rename.from, &canonical, "video", &mut planned_targets).await
                } else {
                    resolve_destination(source_root, &rename.from, &canonical, "video", &mut planned_targets).await
                };
                (to, kind, None, conflict)
            }
        };
        let video_has_conflict = conflict.is_some();
        items.push(ReorgItem {
            from: rename.from.clone(),
            to: to.clone(),
            destination_root_label: target_root_label.clone(),
            kind,
            ai_assisted: true,
            year_source: None,
            conflict,
        });
        if video_has_conflict || kind == "duplicate" {
            continue;
        }
        for (sub_from, sub_to) in find_sidecar_moves(source_root, &rename.from, &to) {
            let (to, kind, sidecar_root_label, conflict) = match (destination, target_root_label.is_some()) {
                (Some((label, destination_root)), true) => {
                    resolve_cross_root_destination(
                        source_root, destination_root, label, &sub_from, &sub_to, "subtitle", &mut planned_targets,
                    )
                    .await
                }
                _ => {
                    let (to, kind, conflict) =
                        resolve_destination(source_root, &sub_from, &sub_to, "subtitle", &mut planned_targets).await;
                    (to, kind, None, conflict)
                }
            };
            items.push(ReorgItem {
                from: sub_from,
                to,
                destination_root_label: sidecar_root_label,
                kind,
                ai_assisted: true,
                year_source: None,
                conflict,
            });
        }
    }
    drop_items_in_place(&mut items);
    ReorgPlan {
        root_label: root_label.to_string(),
        ai_assisted_count: items.iter().filter(|item| item.kind == "video").count() as u32,
        conflict_count: items.iter().filter(|item| item.conflict.is_some()).count() as u32,
        duplicate_count: items.iter().filter(|item| item.kind == "duplicate").count() as u32,
        items,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// macOS and Windows ignore case in names, so the tidy path of a file that
    /// only differs in capitals already "exists": it is the file itself. It used
    /// to be taken for a duplicate and moved into `_duplicates`.
    #[tokio::test]
    async fn a_file_is_never_its_own_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "heat (1995)/Heat (1995).mkv", "only copy");
        write(dir.path(), "heat (1995)/Heat (1995).en.srt", "only subtitles");
        // Neither the recycle bin nor a Mac's hidden companion file is media.
        write(dir.path(), "$RECYCLE.BIN/S-1-5-21/$R0AB12C.mkv", "deleted");
        write(dir.path(), "heat (1995)/._Heat (1995).mkv", "metadata");
        let ignores_case = dir.path().join("HEAT (1995)").exists();

        let plan = scan_root_for_asset_type("movies", dir.path(), MediaRootAssetType::Movies, None, None)
            .await
            .unwrap();

        assert_eq!(plan.duplicate_count, 0, "{:?}", plan.items);
        assert_eq!(plan.items.is_empty(), ignores_case, "{:?}", plan.items);
    }

    /// A folder is only found again under the name Windows really gave it.
    #[test]
    fn folder_names_are_legal_on_windows() {
        let cases = [
            ("R.E.M.", "R.E.M"),
            ("Wait...", "Wait"),
            ("Mr. Robot", "Mr. Robot"),
            ("Con", "Con_"),
            ("nul.1", "nul_.1"),
            ("COM7", "COM7_"),
            ("Company", "Company"),
            ("Heat (1995)", "Heat (1995)"),
        ];
        for (title, windows) in cases {
            assert_eq!(folder_name(title.into(), true), windows, "{title}");
            assert_eq!(folder_name(title.into(), false), title);
        }
        assert_eq!(sanitize("Side A\r\nSide B: Live?"), "Side A  Side B Live");
    }

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    // --- scan & scrape assist renames (issue #494) ---

    #[test]
    fn assist_rename_target_builds_show_season_and_episode_names() {
        let identity = episode_identity("The Falcon and the Winter Soldier", 1, 3);
        assert_eq!(
            assist_rename_target("falcon.winter.soldier/fws.s01e03.1080p.mkv", &identity).as_deref(),
            Some("The Falcon and the Winter Soldier/Season 01/The Falcon and the Winter Soldier - S01E03.mkv")
        );
        let movie = movie_identity("Inception", Some(2010));
        assert_eq!(
            assist_rename_target("inception.2010.1080p/inception.mkv", &movie).as_deref(),
            Some("Inception (2010)/Inception (2010).mkv")
        );
    }

    #[test]
    fn assist_rename_target_is_none_when_already_canonical_or_not_a_video() {
        let movie = movie_identity("Inception", Some(2010));
        assert_eq!(assist_rename_target("Inception (2010)/Inception (2010).mkv", &movie), None);
        assert_eq!(assist_rename_target("Artist/Album/01 Track.flac", &movie), None);
        assert_eq!(assist_rename_target("notes.txt", &movie), None);
    }

    #[test]
    fn assist_rename_target_rejects_titles_that_would_escape_or_hide() {
        // Titles come from AI/TMDb text: never a path outside the root or a
        // hidden folder, however the title is spelled.
        for title in ["..", ".", " .. ", ".hidden", "../../etc", "a\nb"] {
            let movie = movie_identity(title, None);
            let show = episode_identity(title, 1, 1);
            for identity in [movie, show] {
                if let Some(target) = assist_rename_target("x/file.mkv", &identity) {
                    assert!(
                        target.split('/').all(|segment| segment != ".." && !segment.starts_with('.')),
                        "unsafe target {target:?} for {title:?}"
                    );
                    assert!(!target.contains('\n'));
                }
            }
        }
        assert_eq!(assist_rename_target("x/file.mkv", &movie_identity("..", None)), None);
    }

    #[tokio::test]
    async fn plan_assist_renames_moves_video_and_subtitles_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "fws/fws.s01e01.mkv", "one");
        write(root, "fws/fws.s01e01.en.srt", "subs");
        write(root, "fws/fws.s01e02.mkv", "two");
        // A different file already sits where episode 2 would go.
        write(
            root,
            "The Falcon and the Winter Soldier/Season 01/The Falcon and the Winter Soldier - S01E02.mkv",
            "different",
        );
        let renames = vec![
            AssistRename {
                from: "fws/fws.s01e01.mkv".into(),
                identity: episode_identity("The Falcon and the Winter Soldier", 1, 1),
            },
            AssistRename {
                from: "fws/fws.s01e02.mkv".into(),
                identity: episode_identity("The Falcon and the Winter Soldier", 1, 2),
            },
        ];
        let plan = plan_assist_renames("Shows", root, None, &renames).await;
        assert_eq!(plan.root_label, "Shows");
        assert!(plan.items.iter().all(|item| item.ai_assisted && item.destination_root_label.is_none()));
        let first = plan.items.iter().find(|item| item.from == "fws/fws.s01e01.mkv").unwrap();
        assert_eq!(
            first.to,
            "The Falcon and the Winter Soldier/Season 01/The Falcon and the Winter Soldier - S01E01.mkv"
        );
        assert!(first.conflict.is_none());
        let sub = plan.items.iter().find(|item| item.from == "fws/fws.s01e01.en.srt").unwrap();
        assert_eq!(
            sub.to,
            "The Falcon and the Winter Soldier/Season 01/The Falcon and the Winter Soldier - S01E01.en.srt"
        );
        let second = plan.items.iter().find(|item| item.from == "fws/fws.s01e02.mkv").unwrap();
        assert_ne!(
            second.to,
            "The Falcon and the Winter Soldier/Season 01/The Falcon and the Winter Soldier - S01E02.mkv",
            "an occupied destination must never be targeted"
        );
        // Nothing on disk changed while planning.
        assert!(root.join("fws/fws.s01e01.mkv").exists());
    }

    #[tokio::test]
    async fn plan_assist_renames_targets_the_destination_library_for_a_misfiled_show() {
        let dir = tempfile::tempdir().unwrap();
        let movies = dir.path().join("movies");
        let shows = dir.path().join("shows");
        write(&movies, "Falcon Winter Soldier/episode1.mkv", "one");
        fs::create_dir_all(&shows).unwrap();
        let renames = vec![AssistRename {
            from: "Falcon Winter Soldier/episode1.mkv".into(),
            identity: episode_identity("The Falcon and the Winter Soldier", 1, 1),
        }];
        let plan = plan_assist_renames("Movies", &movies, Some(("Shows", shows.as_path())), &renames).await;
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].destination_root_label.as_deref(), Some("Shows"));
        let outcome = apply_plan_with_roots(
            &movies,
            &HashMap::from([("Shows".to_string(), shows.clone())]),
            &plan.items,
        );
        assert_eq!(outcome.applied, 1);
        assert!(shows
            .join("The Falcon and the Winter Soldier/Season 01/The Falcon and the Winter Soldier - S01E01.mkv")
            .exists());
    }

    /// Writes the smallest valid FLAC lofty will parse — a `STREAMINFO`
    /// block (mandatory, fixed 34 bytes) followed by a `VORBIS_COMMENT`
    /// block carrying `artist`/`album` — with no audio frames at all, so
    /// tests can exercise `swarm_media::tags::read_tags` without a real
    /// audio encoder. See the FLAC format spec's metadata block layout
    /// (`https://xiph.org/flac/format.html`).
    fn write_flac_with_tags(root: &Path, relative: &str, artist: &str, album: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();

        let mut data = Vec::new();
        data.extend_from_slice(b"fLaC");

        let mut stream_info = Vec::new();
        stream_info.extend_from_slice(&4096u16.to_be_bytes()); // min block size
        stream_info.extend_from_slice(&4096u16.to_be_bytes()); // max block size
        stream_info.extend_from_slice(&[0, 0, 0]); // min frame size
        stream_info.extend_from_slice(&[0, 0, 0]); // max frame size
        let sample_rate: u32 = 44100;
        let channels_minus_one: u32 = 1;
        let bits_per_sample_minus_one: u32 = 15;
        let info = (sample_rate << 12) | (channels_minus_one << 9) | (bits_per_sample_minus_one << 4);
        stream_info.extend_from_slice(&info.to_be_bytes()); // sample rate/channels/bits/high total-samples bits
        stream_info.extend_from_slice(&0u32.to_be_bytes()); // remaining total-samples bits
        stream_info.extend_from_slice(&[0u8; 16]); // MD5 signature
        assert_eq!(stream_info.len(), 34);
        data.push(0x00); // block type 0 (STREAMINFO), not the last metadata block
        data.extend_from_slice(&(stream_info.len() as u32).to_be_bytes()[1..]);
        data.extend_from_slice(&stream_info);

        let vendor = b"swarm-test";
        let fields = [format!("ARTIST={artist}"), format!("ALBUM={album}")];
        let mut comments = Vec::new();
        comments.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        comments.extend_from_slice(vendor);
        comments.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        for field in &fields {
            let bytes = field.as_bytes();
            comments.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            comments.extend_from_slice(bytes);
        }
        data.push(0x84); // block type 4 (VORBIS_COMMENT), last metadata block
        data.extend_from_slice(&(comments.len() as u32).to_be_bytes()[1..]);
        data.extend_from_slice(&comments);

        fs::write(path, data).unwrap();
    }

    #[tokio::test]
    async fn proposes_a_canonical_movie_folder_for_a_scene_release_name() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "10.Cloverfield.Lane.2016.1080p.BluRay.x264-GROUP.mkv", "x");
        let plan = scan_root("local", dir.path(), None, None).await.unwrap();
        assert_eq!(plan.items.len(), 1);
        let item = &plan.items[0];
        assert_eq!(item.to, "10 Cloverfield Lane (2016)/10 Cloverfield Lane (2016).mkv");
        assert!(item.conflict.is_none());
        assert!(!item.ai_assisted);
    }

    #[tokio::test]
    async fn shows_root_keeps_deep_extras_under_their_one_show_folder() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Aqua Teen Hunger Force/Season 01/Aqua Teen Hunger Force - S01E01.mkv",
            "episode",
        );
        write(
            dir.path(),
            "Aqua Teen Hunger Force/Featurettes/The Movie/Deleted Scenes/Dorm Room Extended.mkv",
            "extra",
        );

        let plan = scan_root_for_asset_type(
            "Shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        let extra = plan
            .items
            .iter()
            .find(|item| item.from.ends_with("Dorm Room Extended.mkv"))
            .expect("deep extra should be normalized");
        assert_eq!(
            extra.to,
            "Aqua Teen Hunger Force/Deleted Scenes/Dorm Room Extended.mkv"
        );
        assert!(!extra.to.starts_with("Dorm Room Extended/"));
    }

    #[tokio::test]
    async fn real_office_numbered_featurette_is_already_canonical_and_stays_put() {
        let dir = tempfile::tempdir().unwrap();
        let path = "The Office/Season 02/Featurettes/Featurettes - S02E04.mkv";
        write(dir.path(), path, "featurette");

        let plan = scan_root_for_asset_type(
            "shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        assert!(plan.items.iter().all(|item| item.from != path));
    }

    #[tokio::test]
    async fn real_office_deleted_scene_in_a_season_moves_under_deleted_scenes() {
        let dir = tempfile::tempdir().unwrap();
        let path = "The Office/Season 07/The Office - S07E13 - S07E13 Ultimatum Deleted Scenes.mkv";
        write(dir.path(), path, "deleted scene");

        let plan = scan_root_for_asset_type(
            "shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        let item = plan.items.iter().find(|item| item.from == path).unwrap();
        assert_eq!(
            item.to,
            "The Office/Season 07/Deleted Scenes/Ultimatum Deleted Scenes.mkv"
        );
    }

    #[tokio::test]
    async fn plex_valid_titled_x_files_episode_is_left_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = "The X-Files/Season 05/The X-Files - S05E07 - The X-Files (1993) - S05E07 - Emily (2) (1080p BluRay x265 Silence).mkv";
        write(dir.path(), path, "episode");

        let plan = scan_root_for_asset_type(
            "shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        assert!(plan.items.iter().all(|item| item.from != path));
    }

    #[tokio::test]
    async fn shows_root_repairs_singleton_extra_folders_created_by_the_old_bug() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Friends/Season 01/Friends - S01E01.mkv",
            "episode",
        );
        write(
            dir.path(),
            "Friends - Gag Reel -The One with Never-Before-Seen Gags new/Friends - Gag Reel -The One with Never-Before-Seen Gags new.mkv",
            "extra",
        );
        write(
            dir.path(),
            "Friends - Gag Reel -The One with Never-Before-Seen Gags new/Friends - Gag Reel -The One with Never-Before-Seen Gags new.en.vtt",
            "subtitle",
        );

        let plan = scan_root_for_asset_type(
            "Shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        let video = plan.items.iter().find(|item| item.kind == "video").unwrap();
        assert_eq!(
            video.to,
            "Friends/Featurettes/Gag Reel -The One with Never-Before-Seen Gags.mkv"
        );
        assert!(plan.items.iter().any(|item| {
            item.kind == "subtitle"
                && item.to
                    == "Friends/Featurettes/Gag Reel -The One with Never-Before-Seen Gags.en.vtt"
        }));
    }

    #[test]
    fn reserved_featurettes_root_is_recovered_under_the_metadata_identified_show() {
        let known = vec!["The Office".to_string()];
        let owners = HashMap::from([(
            "featurettes/season 09/featurettes - s09e23.mkv".to_string(),
            "The Office".to_string(),
        )]);
        let classified = classify_for_reorganization(
            "Featurettes/Season 09/Featurettes - S09E23.mkv",
            MediaRootAssetType::Shows,
            &known,
            &owners,
        )
        .expect("damaged category item should classify");

        assert_eq!(classified.kind, MediaKind::Episode);
        assert_eq!(classified.show_title.as_deref(), Some("The Office"));
        assert_eq!(classified.season, Some(9));
        assert_eq!(classified.episode, None);
        assert_eq!(classified.extra_kind, Some("featurette"));
        assert_eq!(
            canonical_video_path(&classified, "mkv"),
            "The Office/Season 09/Featurettes/Featurettes - S09E23.mkv"
        );
    }

    #[test]
    fn unowned_reserved_category_is_not_treated_as_a_show() {
        assert!(classify_for_reorganization(
            "Featurettes/Season 02/Featurettes - S02E01.mkv",
            MediaRootAssetType::Shows,
            &["Friends".to_string()],
            &HashMap::new(),
        )
        .is_none());
    }

    #[test]
    fn embedded_disc_title_matches_only_its_real_show_prefix() {
        assert!(metadata_title_names_show(
            "The Office: Season 9 (Disc 4)",
            "The Office"
        ));
        assert!(!metadata_title_names_show(
            "The Office: Season 9 (Disc 4)",
            "Office"
        ));
        assert!(!metadata_title_names_show("Super Friends", "Friends"));
    }

    #[test]
    fn old_ova_singleton_is_repaired_before_generic_episode_fallback() {
        let known = vec!["Dragon Ball Z".to_string()];
        let classified = classify_for_reorganization(
            "Dragon Ball Z Side Story - OVA1 - Plan to Eradicate the Saiyans - Part 1/Dragon Ball Z Side Story - OVA1 - Plan to Eradicate the Saiyans - Part 1.mkv",
            MediaRootAssetType::Shows,
            &known,
            &HashMap::new(),
        )
        .expect("OVA should classify as a show extra");

        assert_eq!(classified.show_title.as_deref(), Some("Dragon Ball Z"));
        assert_eq!(classified.episode, None);
        assert!(canonical_video_path(&classified, "mkv").starts_with("Dragon Ball Z/Other/"));
    }

    #[test]
    fn picture_drama_singleton_nests_under_its_known_series() {
        let known = vec!["Mobile Suit Gundam Wing".to_string()];
        let classified = classify_for_reorganization(
            "Mobile Suit Gundam Wing Frozen Teardrop Picture Drama/Mobile Suit Gundam Wing Frozen Teardrop Picture Drama.mkv",
            MediaRootAssetType::Shows,
            &known,
            &HashMap::new(),
        )
        .expect("picture drama should classify as a show extra");

        assert_eq!(classified.show_title.as_deref(), Some("Mobile Suit Gundam Wing"));
        assert!(canonical_video_path(&classified, "mkv")
            .starts_with("Mobile Suit Gundam Wing/Other/"));
    }

    #[tokio::test]
    async fn artwork_only_spelling_alias_merges_into_the_video_show_root() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Dragon Ball SUPER/Season 05/Dragon Ball SUPER - S05E55.mkv",
            "episode",
        );
        write(
            dir.path(),
            "Dragonball Super/Season 5 (2017-18)/images/episode-poster.jpg",
            "artwork",
        );

        let plan = scan_root_for_asset_type(
            "shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        let artwork = plan
            .items
            .iter()
            .find(|item| item.from.ends_with("episode-poster.jpg"))
            .expect("artwork alias should be merged");
        assert_eq!(
            artwork.to,
            "Dragon Ball SUPER/Season 05/images/episode-poster.jpg"
        );
        assert_eq!(artwork.kind, "artwork");
    }

    #[tokio::test]
    async fn nfo_title_merges_a_year_named_show_with_its_stripped_video_root() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Sealab/Season 01/Sealab - S01E01.mkv",
            "episode",
        );
        write(
            dir.path(),
            "Sealab 2021/tvshow.nfo",
            "<tvshow><title>Sealab 2021</title><year>2000</year></tvshow>",
        );
        write(
            dir.path(),
            "Sealab 2021/Season 1/images/episode-poster.jpg",
            "artwork",
        );

        let plan = scan_root_for_asset_type(
            "shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        assert!(plan.items.iter().any(|item| {
            item.from == "Sealab/Season 01/Sealab - S01E01.mkv"
                && item.to == "Sealab 2021/Season 01/Sealab - S01E01.mkv"
                && item.kind == "video"
        }));
        assert!(plan.items.iter().any(|item| {
            item.from == "Sealab 2021/Season 1/images/episode-poster.jpg"
                && item.to == "Sealab 2021/Season 01/images/episode-poster.jpg"
                && item.kind == "artwork"
        }));
        assert!(plan
            .items
            .iter()
            .all(|item| item.from != "Sealab 2021/tvshow.nfo"));
    }

    #[tokio::test]
    async fn shows_root_keeps_feature_films_classified_as_movies() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Dragon Ball Z/Season 01/Dragon Ball Z - S01E01.mkv",
            "episode",
        );
        write(
            dir.path(),
            "Dragon Ball Z - M01 - Dead Zone/Dragon Ball Z - M01 - Dead Zone.mkv",
            "movie",
        );
        write(
            dir.path(),
            "Dragon Ball Super - BROLY (2018)/Dragon Ball Super - BROLY (2018).mkv",
            "movie",
        );

        let plan = scan_root_for_asset_type(
            "Shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        assert!(plan.items.iter().all(|item| {
            !item.from.contains("M01 - Dead Zone") && !item.from.contains("BROLY (2018)")
        }));
    }

    // --- TMDb year backfill (issue #297) ---

    async fn spawn_mock_tmdb(router: axum::Router) -> TmdbClient {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let base = format!("http://{addr}");
        TmdbClient::with_base_urls("key", &base, &base)
    }

    #[tokio::test]
    async fn repeated_movie_titles_share_one_tmdb_lookup_and_reuse_the_cache() {
        use axum::routing::get;
        use axum::Json;
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = Arc::clone(&calls);
        let router = axum::Router::new().route(
            "/search/movie",
            get(move || {
                let handler_calls = Arc::clone(&handler_calls);
                async move {
                    handler_calls.fetch_add(1, Ordering::Relaxed);
                    Json(json!({"results": [
                        {"id": 348, "title": "Alien", "original_title": "Alien", "release_date": "1979-05-25", "vote_count": 15000}
                    ]}))
                }
            }),
        );
        let tmdb = spawn_mock_tmdb(router).await;
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Alien/Alien.mp4", "first encode");
        write(dir.path(), "Alien/Alien.mkv", "second encode");
        let inventory = RootInventory::collect(dir.path()).unwrap();
        let mut cache = HashMap::new();

        scan_inventory_for_asset_type(
            "movies",
            dir.path(),
            MediaRootAssetType::Movies,
            &inventory,
            None,
            Some(&tmdb),
            &mut cache,
        )
        .await
        .unwrap();
        scan_inventory_for_asset_type(
            "movies",
            dir.path(),
            MediaRootAssetType::Movies,
            &inventory,
            None,
            Some(&tmdb),
            &mut cache,
        )
        .await
        .unwrap();

        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(cache.get("confident-v2:alien"), Some(&Some(1979)));
    }

    #[tokio::test]
    async fn real_house_scan_uses_the_original_title_to_select_1985() {
        use axum::routing::get;
        use axum::Json;
        use serde_json::json;

        let router = axum::Router::new().route(
            "/search/movie",
            get(|| async {
                Json(json!({"results": [
                    {"id": 25623, "title": "House", "original_title": "ハウス", "release_date": "1977-08-26", "vote_count": 700},
                    {"id": 11415, "title": "House", "original_title": "House", "release_date": "1985-12-06", "vote_count": 1800}
                ]}))
            }),
        );
        let tmdb = spawn_mock_tmdb(router).await;
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "House/House.mp4", "movie");

        let plan = scan_root_for_asset_type(
            "movies",
            dir.path(),
            MediaRootAssetType::Movies,
            None,
            Some(&tmdb),
        )
        .await
        .unwrap();

        let item = plan
            .items
            .iter()
            .find(|item| item.from == "House/House.mp4")
            .unwrap();
        assert_eq!(item.to, "House (1985)/House (1985).mp4");
        assert_eq!(item.year_source, Some("tmdb"));
    }

    #[tokio::test]
    async fn a_confident_tmdb_match_fills_in_a_missing_movie_year() {
        use axum::routing::get;
        use axum::Json;
        use serde_json::json;

        let router = axum::Router::new().route(
            "/search/movie",
            get(|| async {
                Json(json!({"results": [
                    {"id": 348, "title": "Alien", "release_date": "1979-05-25", "popularity": 40.0, "vote_count": 12000}
                ]}))
            }),
        );
        let tmdb = spawn_mock_tmdb(router).await;

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Alien.mkv", "x");
        let plan = scan_root("local", dir.path(), None, Some(&tmdb)).await.unwrap();

        assert_eq!(plan.items.len(), 1);
        let item = &plan.items[0];
        assert_eq!(item.to, "Alien (1979)/Alien (1979).mkv");
        assert_eq!(item.year_source, Some("tmdb"));
        assert_eq!(plan.tmdb_year_count, 1);
    }

    #[tokio::test]
    async fn real_halloween_5_scan_produces_one_canonical_destination_without_numbering() {
        use axum::routing::get;
        use axum::Json;
        use serde_json::json;

        let router = axum::Router::new().route(
            "/search/movie",
            get(|| async {
                Json(json!({"results": [
                    {"id": 11361, "title": "Halloween 5: The Revenge of Michael Myers", "release_date": "1989-10-12", "popularity": 20.0, "vote_count": 1300}
                ]}))
            }),
        );
        let tmdb = spawn_mock_tmdb(router).await;
        let dir = tempfile::tempdir().unwrap();
        let from = "Halloween 5 The Revenge of Michael Myers/Halloween 5 The Revenge of Michael Myers.mp4";
        write(dir.path(), from, "movie");

        let plan = scan_root_for_asset_type(
            "movies",
            dir.path(),
            MediaRootAssetType::Movies,
            None,
            Some(&tmdb),
        )
        .await
        .unwrap();

        let matching: Vec<_> = plan.items.iter().filter(|item| item.from == from).collect();
        assert_eq!(matching.len(), 1);
        assert_eq!(
            matching[0].to,
            "Halloween 5 The Revenge of Michael Myers (1989)/Halloween 5 The Revenge of Michael Myers (1989).mp4"
        );
        assert!(matching[0].conflict.is_none());
    }

    #[tokio::test]
    async fn an_ambiguous_tmdb_match_leaves_the_year_unfilled() {
        use axum::routing::get;
        use axum::Json;
        use serde_json::json;

        let router = axum::Router::new().route(
            "/search/movie",
            get(|| async {
                Json(json!({"results": [
                    {"id": 1, "title": "Scream", "release_date": "1996-12-20", "popularity": 30.0, "vote_count": 8000},
                    {"id": 2, "title": "Scream", "release_date": "2022-01-14", "popularity": 25.0, "vote_count": 4000}
                ]}))
            }),
        );
        let tmdb = spawn_mock_tmdb(router).await;

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Scream.mkv", "x");
        let plan = scan_root("local", dir.path(), None, Some(&tmdb)).await.unwrap();

        assert_eq!(plan.items.len(), 1);
        let item = &plan.items[0];
        assert_eq!(item.to, "Scream/Scream.mkv");
        assert_eq!(item.year_source, None);
        assert_eq!(plan.tmdb_year_count, 0);
    }

    #[tokio::test]
    async fn brings_a_matching_subtitle_sidecar_along() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat.1995.mkv", "x");
        write(dir.path(), "Heat.1995.en.srt", "x");
        write(dir.path(), "Heat.1995.es.vtt", "x");
        let plan = scan_root("local", dir.path(), None, None).await.unwrap();
        let subtitles: Vec<_> = plan.items.iter().filter(|i| i.kind == "subtitle").collect();
        assert_eq!(subtitles.len(), 2);
        assert!(subtitles.iter().any(|item| item.to == "Heat (1995)/Heat (1995).en.srt"));
        assert!(subtitles.iter().any(|item| item.to == "Heat (1995)/Heat (1995).es.vtt"));
        assert!(subtitles.iter().all(|item| item.conflict.is_none()));
        assert!(plan.items.iter().all(|item| item.kind != "orphan"));
        assert_eq!(plan.orphan_count, 0);
    }

    #[tokio::test]
    async fn carries_scraped_video_artwork_when_media_changes_parent() {
        let dir = tempfile::tempdir().unwrap();
        let from = "Aqua Teen Hunger Force/Featurettes/Vol. 2/Aqua Teen Hunger Force (2000) - S00E01 - Baffler Meal.mkv";
        write(dir.path(), from, "video");
        write(
            dir.path(),
            "Aqua Teen Hunger Force/Featurettes/Vol. 2/images/Aqua Teen Hunger Force (2000) - S00E01 - Baffler Meal-tmdb-poster.jpg",
            "poster",
        );

        let plan = scan_root_for_asset_type(
            "shows",
            dir.path(),
            MediaRootAssetType::Shows,
            None,
            None,
        )
        .await
        .unwrap();

        let video = plan
            .items
            .iter()
            .find(|item| item.kind == "video")
            .expect("episode should be reorganized");
        let artwork = plan
            .items
            .iter()
            .find(|item| item.kind == "artwork")
            .expect("managed artwork should follow the episode");
        let video_parent = Path::new(&video.to).parent().unwrap();
        assert_eq!(
            artwork.to,
            to_unix(&video_parent.join(
                "images/Aqua Teen Hunger Force (2000) - S00E01 - Baffler Meal-tmdb-poster.jpg"
            ))
        );
    }

    // --- Orphaned sidecar detection (issue #298) ---

    #[tokio::test]
    async fn flags_a_leftover_subtitle_and_artwork_file_with_no_matching_video_as_orphaned() {
        let dir = tempfile::tempdir().unwrap();
        // The movie has already been reorganized into its canonical folder...
        write(dir.path(), "Heat (1995)/Heat (1995).mkv", "x");
        // ...but a subtitle and poster left over from the old
        // "Heat.1995.1080p" naming scheme are still loose at the root,
        // pointing at nothing.
        write(dir.path(), "Heat.1995.1080p.vtt", "x");
        write(dir.path(), "Heat.1995.1080p.jpg", "x");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        let orphans: Vec<_> = plan.items.iter().filter(|i| i.kind == "orphan").collect();
        assert_eq!(orphans.len(), 2);
        assert!(orphans.iter().any(|i| i.from == "Heat.1995.1080p.vtt" && i.to == "_orphaned/Heat.1995.1080p.vtt"));
        assert!(orphans.iter().any(|i| i.from == "Heat.1995.1080p.jpg" && i.to == "_orphaned/Heat.1995.1080p.jpg"));
        assert!(orphans.iter().all(|i| i.conflict.is_none()));
        assert_eq!(plan.orphan_count, 2);
    }

    #[tokio::test]
    async fn movies_root_repairs_a_uniquely_matching_old_whisper_subtitle() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Black Widow (2021)/Black Widow (2021).mkv",
            "movie",
        );
        write(
            dir.path(),
            "Black Widow (1080p)-whisper-english-subtitles.vtt",
            "subtitle",
        );

        let plan = scan_root_for_asset_type(
            "movies",
            dir.path(),
            MediaRootAssetType::Movies,
            None,
            None,
        )
        .await
        .unwrap();

        let subtitle = plan
            .items
            .iter()
            .find(|item| item.kind == "subtitle")
            .expect("old subtitle should follow its uniquely matching movie");
        assert_eq!(
            subtitle.to,
            "Black Widow (2021)/Black Widow (2021)-whisper-english-subtitles.vtt"
        );
        assert!(plan.items.iter().all(|item| item.kind != "orphan"));
    }

    #[tokio::test]
    async fn music_root_leaves_album_art_and_bundled_video_extras_untouched() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Artist/Album/01 - Song.flac", "track");
        write(dir.path(), "Artist/Album/cover.jpg", "artwork");
        write(dir.path(), "Artist/Album/Extras/music-video.mpg", "video");

        let plan = scan_root_for_asset_type(
            "music",
            dir.path(),
            MediaRootAssetType::Music,
            None,
            None,
        )
        .await
        .unwrap();

        assert!(plan.items.is_empty());
        assert_eq!(plan.orphan_count, 0);
        let roots = vec![
            RootExpectation {
                label: "music".into(),
                expected_kind: Some(MediaKind::Track),
            },
            RootExpectation {
                label: "movies".into(),
                expected_kind: Some(MediaKind::Movie),
            },
        ];
        assert!(find_misplaced_content_for_asset_type(
            "music",
            dir.path(),
            &roots,
            MediaRootAssetType::Music,
        )
        .unwrap()
        .is_empty());
    }

    #[tokio::test]
    async fn does_not_flag_a_sidecar_that_still_matches_a_video_as_orphaned() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat.1995.mkv", "x");
        write(dir.path(), "Heat.1995.en.srt", "x");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        assert!(plan.items.iter().any(|i| i.kind == "subtitle" && i.from == "Heat.1995.en.srt"));
        assert!(plan.items.iter().all(|i| i.kind != "orphan"));
        assert_eq!(plan.orphan_count, 0);
    }

    #[tokio::test]
    async fn does_not_treat_scraped_artwork_under_an_images_folder_as_orphaned() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat (1995)/Heat (1995).mkv", "x");
        write(dir.path(), "Heat (1995)/images/heat-1995-tmdb-poster.jpg", "x");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        assert!(plan.items.iter().all(|i| i.kind != "orphan"));
        assert_eq!(plan.orphan_count, 0);
    }

    #[tokio::test]
    async fn ignores_cleanup_containment_folders_at_the_root() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat.1995.BDRip.x264-GROUP.mkv", "x");
        // Legacy quarantine folders (this tool's own `_orphaned`/`_duplicates`,
        // and `fix_movies_layout`'s `_cleanup_leftovers/`) plus a generic
        // `_cleanup/` holding folder — none of these should ever surface a
        // reorganize candidate from a rescan (issue #319).
        write(dir.path(), "_cleanup/Se7en.1995.BDRip.x264-GROUP.mkv", "y");
        write(dir.path(), "_cleanup_leftovers/Se7en.1995.BDRip.x264-GROUP.mkv", "y");
        write(dir.path(), "_orphaned/some-poster.jpg", "y");
        write(dir.path(), "_duplicates/Se7en.1995.BDRip.x264-GROUP.mkv", "y");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].from, "Heat.1995.BDRip.x264-GROUP.mkv");
        assert_eq!(plan.items[0].to, "Heat (1995)/Heat (1995).mkv");
    }

    #[tokio::test]
    async fn leaves_a_different_existing_movie_destination_as_a_conflict() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat.1995.mkv", "x");
        write(dir.path(), "Heat (1995)/Heat (1995).mkv", "already here");
        let plan = scan_root("local", dir.path(), None, None).await.unwrap();
        let video = plan.items.iter().find(|i| i.kind == "video").expect("video item");
        assert!(video.conflict.is_some());
        assert_eq!(video.kind, "video");
        assert_eq!(video.to, "Heat (1995)/Heat (1995).mkv");
        assert_eq!(plan.conflict_count, 1);
        assert_eq!(plan.duplicate_count, 0);
    }

    // --- True duplicate detection by content fingerprint (issue #299) ---

    #[tokio::test]
    async fn a_byte_identical_conflict_is_proposed_as_a_duplicate_move_and_never_touches_the_canonical_file() {
        let dir = tempfile::tempdir().unwrap();
        // Already organized correctly...
        write(dir.path(), "Heat (1995)/Heat (1995).mkv", "same bytes");
        // ...and a scene-release-named leftover with byte-identical content,
        // the shape of `Movies/_cleanup_leftovers/` from the Plex
        // compatibility audit.
        write(dir.path(), "Heat.1995.BDRip.x264-GROUP.mkv", "same bytes");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        let duplicate = plan.items.iter().find(|i| i.kind == "duplicate").expect("duplicate item");
        assert_eq!(duplicate.from, "Heat.1995.BDRip.x264-GROUP.mkv");
        assert_eq!(duplicate.to, "_duplicates/Heat.1995.BDRip.x264-GROUP.mkv");
        assert!(duplicate.conflict.is_none());
        assert_eq!(plan.duplicate_count, 1);
        assert_eq!(plan.conflict_count, 0);
        assert_eq!(
            fs::read_to_string(dir.path().join("Heat (1995)/Heat (1995).mkv")).unwrap(),
            "same bytes"
        );
    }

    #[tokio::test]
    async fn a_different_movie_collision_is_left_in_place_for_review() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat (1995)/Heat (1995).mkv", "the real thing");
        write(dir.path(), "Heat.1995.BDRip.x264-GROUP.mkv", "an unrelated remux");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        let video = plan.items.iter().find(|i| i.kind == "video").expect("video item");
        assert_eq!(video.from, "Heat.1995.BDRip.x264-GROUP.mkv");
        assert!(video.conflict.is_some());
        assert_eq!(video.to, "Heat (1995)/Heat (1995).mkv");
        assert!(plan.items.iter().all(|i| i.kind != "duplicate"));
        assert_eq!(plan.duplicate_count, 0);
        assert_eq!(plan.conflict_count, 1);
    }

    #[tokio::test]
    async fn leaves_an_already_canonical_file_out_of_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat (1995)/Heat (1995).mkv", "x");
        let plan = scan_root("local", dir.path(), None, None).await.unwrap();
        assert!(plan.items.is_empty());
    }

    #[tokio::test]
    async fn proposes_every_video_even_when_metadata_is_incomplete_and_ai_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "asdf1234.mkv", "x");
        let plan = scan_root("local", dir.path(), None, None).await.unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].to, "asdf1234/asdf1234.mkv");
        assert_eq!(plan.ai_assisted_count, 0);
    }

    #[tokio::test]
    async fn multiple_movie_sources_never_get_invented_numbered_destinations() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat.1995.mp4", "x");
        write(dir.path(), "Heat (1995).mp4", "x");
        let plan = scan_root("local", dir.path(), None, None).await.unwrap();
        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.items.iter().filter(|item| item.conflict.is_some()).count(), 1);
        assert_eq!(plan.items[0].to, "Heat (1995)/Heat (1995).mp4");
        assert_eq!(plan.items[1].to, "Heat (1995)/Heat (1995).mp4");
    }

    #[test]
    fn apply_plan_renames_files_and_never_touches_a_conflicting_item() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat.1995.mkv", "original content");
        let items = vec![
            ReorgItem {
                from: "Heat.1995.mkv".to_string(),
                to: "Heat (1995)/Heat (1995).mkv".to_string(),
                kind: "video",
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict: None,
            },
            ReorgItem {
                from: "does-not-exist.srt".to_string(),
                to: "Heat (1995)/Heat (1995).srt".to_string(),
                kind: "subtitle",
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict: Some("a file already exists at the destination".to_string()),
            },
        ];
        let outcome = apply_plan(dir.path(), &items);
        assert_eq!(outcome.applied, 1);
        assert_eq!(outcome.skipped, 1);
        assert!(!dir.path().join("Heat.1995.mkv").exists());
        assert_eq!(
            fs::read_to_string(dir.path().join("Heat (1995)/Heat (1995).mkv")).unwrap(),
            "original content"
        );
    }

    #[test]
    fn apply_plan_removes_empty_sibling_trees_after_all_moves_finish() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Old Show/Extras A/one.jpg", "one");
        write(dir.path(), "Old Show/Extras B/two.jpg", "two");
        fs::create_dir_all(dir.path().join("Stale Show/Old Extras/Empty")).unwrap();
        let items = vec![
            ReorgItem {
                from: "Old Show/Extras A/one.jpg".to_string(),
                to: "New Show/Extras A/one.jpg".to_string(),
                kind: "artwork",
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict: None,
            },
            ReorgItem {
                from: "Old Show/Extras B/two.jpg".to_string(),
                to: "New Show/Extras B/two.jpg".to_string(),
                kind: "artwork",
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict: None,
            },
        ];

        let outcome = apply_plan(dir.path(), &items);

        assert_eq!(outcome.applied, 2);
        assert!(!dir.path().join("Old Show").exists());
        assert!(!dir.path().join("Stale Show").exists());
        assert!(dir.path().join("New Show/Extras A/one.jpg").exists());
        assert!(dir.path().join("New Show/Extras B/two.jpg").exists());
    }

    #[test]
    fn apply_plan_never_overwrites_a_destination_that_appeared_after_scan() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Heat.1995.mkv", "source content");
        write(dir.path(), "Heat (1995)/Heat (1995).mkv", "unrelated existing file");
        let items = vec![ReorgItem {
            from: "Heat.1995.mkv".to_string(),
            to: "Heat (1995)/Heat (1995).mkv".to_string(),
            kind: "video",
            destination_root_label: None,
            ai_assisted: false,
            year_source: None,
            conflict: None,
        }];
        let outcome = apply_plan(dir.path(), &items);
        assert_eq!(outcome.applied, 0);
        assert_eq!(outcome.skipped, 1);
        assert_eq!(fs::read_to_string(dir.path().join("Heat.1995.mkv")).unwrap(), "source content");
        assert_eq!(
            fs::read_to_string(dir.path().join("Heat (1995)/Heat (1995).mkv")).unwrap(),
            "unrelated existing file"
        );
    }

    #[test]
    fn undo_plan_restores_only_successfully_applied_moves() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Aqua Teen Hunger Force - Deleted Scene.mkv", "video");
        write(dir.path(), "Aqua Teen Hunger Force - Deleted Scene.en.srt", "subtitle");
        let items = vec![
            ReorgItem {
                from: "Aqua Teen Hunger Force - Deleted Scene.mkv".to_string(),
                to: "Aqua Teen Hunger Force/Deleted Scenes/Deleted Scene.mkv".to_string(),
                kind: "video",
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict: None,
            },
            ReorgItem {
                from: "Aqua Teen Hunger Force - Deleted Scene.en.srt".to_string(),
                to: "Aqua Teen Hunger Force/Deleted Scenes/Deleted Scene.en.srt".to_string(),
                kind: "subtitle",
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict: None,
            },
            ReorgItem {
                from: "missing.jpg".to_string(),
                to: "Aqua Teen Hunger Force/poster.jpg".to_string(),
                kind: "artwork",
                destination_root_label: None,
                ai_assisted: false,
                year_source: None,
                conflict: None,
            },
        ];

        let applied = apply_plan(dir.path(), &items);
        assert_eq!(applied.applied, 2);
        assert_eq!(applied.skipped, 1);
        assert_eq!(applied.applied_moves.len(), 2);

        let undone = undo_plan(dir.path(), &applied.applied_moves);
        assert_eq!(undone.applied, 2);
        assert_eq!(undone.skipped, 0);
        assert_eq!(
            fs::read_to_string(dir.path().join("Aqua Teen Hunger Force - Deleted Scene.mkv")).unwrap(),
            "video"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("Aqua Teen Hunger Force - Deleted Scene.en.srt")).unwrap(),
            "subtitle"
        );
        assert!(!dir.path().join("Aqua Teen Hunger Force").exists());
    }

    #[test]
    fn undo_plan_never_overwrites_an_original_path_that_reappeared() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Friends - Gag Reel.mkv", "original");
        let items = vec![ReorgItem {
            from: "Friends - Gag Reel.mkv".to_string(),
            to: "Friends/Featurettes/Gag Reel.mkv".to_string(),
            kind: "video",
            destination_root_label: None,
            ai_assisted: false,
            year_source: None,
            conflict: None,
        }];
        let applied = apply_plan(dir.path(), &items);
        write(dir.path(), "Friends - Gag Reel.mkv", "new file");

        let undone = undo_plan(dir.path(), &applied.applied_moves);

        assert_eq!(undone.applied, 0);
        assert_eq!(undone.skipped, 1);
        assert_eq!(fs::read_to_string(dir.path().join("Friends - Gag Reel.mkv")).unwrap(), "new file");
        assert_eq!(
            fs::read_to_string(dir.path().join("Friends/Featurettes/Gag Reel.mkv")).unwrap(),
            "original"
        );
    }

    // --- Music library reorganization (issue #300) ---

    #[tokio::test]
    async fn flattens_an_intermediate_grouping_folder_between_artist_and_album() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Artist/Album/2003 - Some Album/01 - Track.mp3", "x");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        let track = plan.items.iter().find(|i| i.kind == "track").expect("track item");
        assert_eq!(track.from, "Artist/Album/2003 - Some Album/01 - Track.mp3");
        assert_eq!(track.to, "Artist/2003 - Some Album/01 - Track.mp3");
        assert!(track.conflict.is_none());
        assert!(!track.ai_assisted);
    }

    #[tokio::test]
    async fn carries_shared_album_art_when_flattening_a_music_group_folder() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Artist/Album/2003 - Some Album/01 - Track.mp3", "x");
        write(
            dir.path(),
            "Artist/Album/2003 - Some Album/images/album-cover.jpg",
            "cover",
        );

        let plan = scan_root_for_asset_type(
            "music",
            dir.path(),
            MediaRootAssetType::Music,
            None,
            None,
        )
        .await
        .unwrap();

        assert!(plan.items.iter().any(|item| {
            item.kind == "artwork"
                && item.to == "Artist/2003 - Some Album/images/album-cover.jpg"
        }));
    }

    #[tokio::test]
    async fn real_tiesto_nested_single_keeps_its_release_name() {
        let dir = tempfile::tempdir().unwrap();
        let from = "Tiesto/Singles/Tiesto/2010 - Tiesto - Goldrush [Magik Muzik 886-0] WEB/02 - Goldrush (Edit).mp3";
        write(dir.path(), from, "track");

        let plan = scan_root_for_asset_type(
            "music",
            dir.path(),
            MediaRootAssetType::Music,
            None,
            None,
        )
        .await
        .unwrap();

        let track = plan.items.iter().find(|item| item.from == from).unwrap();
        assert_eq!(
            track.to,
            "Tiesto/2010 - Tiesto - Goldrush [Magik Muzik 886-0] WEB/02 - Goldrush (Edit).mp3"
        );
        assert!(!track.to.starts_with("Tiesto/Tiesto/"));
    }

    #[tokio::test]
    async fn real_tiesto_compilation_keeps_the_release_below_multiple_wrappers() {
        let dir = tempfile::tempdir().unwrap();
        let from = "Tiesto/albums/Compilation albums/2010 - Magikal Journey The Hits Collection 1998 - 2008 [MBB9929] 2CD/1-14. Tiesto - Goldrush.mp3";
        write(dir.path(), from, "track");

        let plan = scan_root_for_asset_type(
            "music",
            dir.path(),
            MediaRootAssetType::Music,
            None,
            None,
        )
        .await
        .unwrap();

        let track = plan.items.iter().find(|item| item.from == from).unwrap();
        assert_eq!(
            track.to,
            "Tiesto/2010 - Magikal Journey The Hits Collection 1998 - 2008 [MBB9929] 2CD/114 - Tiesto - Goldrush.mp3"
        );
    }

    #[tokio::test]
    async fn multidisc_folder_uses_plex_disc_plus_track_filename() {
        let dir = tempfile::tempdir().unwrap();
        let from = "ATB/Album/2011 - Distant Earth/CD2/03. Twisted Love.flac";
        write(dir.path(), from, "track");

        let plan = scan_root_for_asset_type(
            "music",
            dir.path(),
            MediaRootAssetType::Music,
            None,
            None,
        )
        .await
        .unwrap();

        let track = plan.items.iter().find(|item| item.from == from).unwrap();
        assert_eq!(
            track.to,
            "ATB/2011 - Distant Earth/203 - Twisted Love.flac"
        );
    }

    #[tokio::test]
    async fn a_loose_track_with_a_readable_album_tag_moves_under_that_album() {
        let dir = tempfile::tempdir().unwrap();
        write_flac_with_tags(
            dir.path(),
            "Armin van Buuren/01 - Blank State.flac",
            "Armin van Buuren",
            "A State Of Trance",
        );

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        let track = plan.items.iter().find(|i| i.kind == "track").expect("track item");
        assert_eq!(track.from, "Armin van Buuren/01 - Blank State.flac");
        assert_eq!(track.to, "Armin van Buuren/A State Of Trance/01 - Blank State.flac");
        assert!(track.conflict.is_none());
    }

    #[tokio::test]
    async fn a_loose_track_with_no_usable_album_tag_is_left_out_of_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        // Not a real, tag-readable audio file, so `read_tags` finds nothing —
        // same as a genuinely untagged loose track.
        write(dir.path(), "Paul Oakenfold/Essential Mix 2001-03-04.mp3", "x");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        assert!(plan.items.iter().all(|i| i.from != "Paul Oakenfold/Essential Mix 2001-03-04.mp3"));
    }

    #[tokio::test]
    async fn leaves_an_already_canonical_track_out_of_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Pink Floyd/The Wall/05 - Hey You.flac", "x");

        let plan = scan_root("local", dir.path(), None, None).await.unwrap();

        assert!(plan.items.iter().all(|i| i.kind != "track"));
    }

    // --- Wrong-media-root detection and reviewed correction (issue #301) ---

    #[tokio::test]
    async fn flags_an_episode_shaped_file_under_a_movies_root_and_names_the_shows_root() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Dragon Ball Super/Dragon.Ball.Super.S01E01.mkv", "x");
        let roots = vec![
            RootExpectation {
                label: "Movies".to_string(),
                expected_kind: Some(MediaKind::Movie),
            },
            RootExpectation {
                label: "Shows".to_string(),
                expected_kind: Some(MediaKind::Episode),
            },
        ];

        let misplaced = find_misplaced_content("Movies", dir.path(), &roots).unwrap();

        assert_eq!(misplaced.len(), 1);
        assert_eq!(misplaced[0].path, "Dragon Ball Super/Dragon.Ball.Super.S01E01.mkv");
        assert_eq!(misplaced[0].kind, "episode");
        assert_eq!(misplaced[0].current_root_label, "Movies");
        assert_eq!(misplaced[0].correct_root_label, "Shows");
    }

    #[tokio::test]
    async fn does_not_flag_content_that_matches_its_own_roots_expected_kind() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "10.Cloverfield.Lane.2016.1080p.BluRay.x264-GROUP.mkv", "x");
        let roots = vec![RootExpectation {
            label: "Movies".to_string(),
            expected_kind: Some(MediaKind::Movie),
        }];

        let misplaced = find_misplaced_content("Movies", dir.path(), &roots).unwrap();

        assert!(misplaced.is_empty());
    }

    #[test]
    fn typed_shows_detection_keeps_extras_but_reports_a_feature_film() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Aqua Teen Hunger Force/Season 01/Aqua Teen Hunger Force - S01E01.mkv",
            "episode",
        );
        write(
            dir.path(),
            "Aqua Teen Hunger Force/Deleted Scenes/Dorm Room Extended.mkv",
            "extra",
        );
        write(
            dir.path(),
            "Aqua Teen Hunger Force Colon Movie Film for Theaters (2007)/Aqua Teen Hunger Force Colon Movie Film for Theaters (2007).mkv",
            "movie",
        );
        let roots = vec![
            RootExpectation {
                label: "shows".to_string(),
                expected_kind: Some(MediaKind::Episode),
            },
            RootExpectation {
                label: "movies".to_string(),
                expected_kind: Some(MediaKind::Movie),
            },
        ];

        let misplaced = find_misplaced_content_for_asset_type(
            "shows",
            dir.path(),
            &roots,
            MediaRootAssetType::Shows,
        )
        .unwrap();

        assert_eq!(misplaced.len(), 1);
        assert!(misplaced[0].path.contains("Colon Movie Film for Theaters"));
    }

    #[tokio::test]
    async fn cross_root_movie_move_and_undo_are_journaled_and_safe() {
        let shows = tempfile::tempdir().unwrap();
        let movies = tempfile::tempdir().unwrap();
        let path = "Aqua Teen Hunger Force Colon Movie Film for Theaters (2007)/Aqua Teen Hunger Force Colon Movie Film for Theaters (2007).mkv";
        write(shows.path(), path, "movie");
        let misplaced = vec![MisplacedItem {
            path: path.to_string(),
            kind: "movie",
            current_root_label: "shows".to_string(),
            correct_root_label: "movies".to_string(),
        }];
        let items = plan_misplaced_moves(shows.path(), movies.path(), "movies", &misplaced).await;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].destination_root_label.as_deref(), Some("movies"));

        let roots = HashMap::from([("movies".to_string(), movies.path().to_path_buf())]);
        let applied = apply_plan_with_roots(shows.path(), &roots, &items);
        assert_eq!(applied.applied, 1);
        assert!(!shows.path().join(path).exists());
        assert!(movies.path().join(path).exists());

        let undone = undo_plan_with_roots(shows.path(), &roots, &applied.applied_moves);
        assert_eq!(undone.applied, 1);
        assert!(shows.path().join(path).exists());
        assert!(!movies.path().join(path).exists());
    }

    #[tokio::test]
    async fn a_mixed_root_never_reports_anything() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Dragon Ball Super/Dragon.Ball.Super.S01E01.mkv", "x");
        let roots = vec![
            RootExpectation {
                label: "Everything".to_string(),
                expected_kind: None,
            },
            RootExpectation {
                label: "Shows".to_string(),
                expected_kind: Some(MediaKind::Episode),
            },
        ];

        let misplaced = find_misplaced_content("Everything", dir.path(), &roots).unwrap();

        assert!(misplaced.is_empty());
    }

    #[tokio::test]
    async fn an_ambiguous_correct_root_is_left_out_of_the_report() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Dragon Ball Super/Dragon.Ball.Super.S01E01.mkv", "x");
        let roots = vec![
            RootExpectation {
                label: "Movies".to_string(),
                expected_kind: Some(MediaKind::Movie),
            },
            RootExpectation {
                label: "Shows A".to_string(),
                expected_kind: Some(MediaKind::Episode),
            },
            RootExpectation {
                label: "Shows B".to_string(),
                expected_kind: Some(MediaKind::Episode),
            },
        ];

        let misplaced = find_misplaced_content("Movies", dir.path(), &roots).unwrap();

        assert!(misplaced.is_empty());
    }

    /// Findings remain structurally separate from executable reviewed
    /// moves; `plan_misplaced_moves` is the only conversion point.
    #[test]
    fn misplaced_findings_cannot_be_applied_without_planning() {
        let _: fn(&Path, &[ReorgItem]) -> ApplyOutcome = apply_plan;
    }
}
