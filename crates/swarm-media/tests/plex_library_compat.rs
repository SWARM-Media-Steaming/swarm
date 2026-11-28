//! Plex migration compatibility (issue #247).
//!
//! The enforced principle: **if Plex can correctly scan and use an existing
//! library according to its current documented conventions, SWARM must also
//! scan and use that library without requiring any filesystem change.**
//!
//! Each test builds a representative Plex-valid layout on disk, scans it,
//! and asserts (a) the catalog SWARM produced matches what Plex would show,
//! (b) not one file was renamed, moved, or created, and (c) a clean Plex
//! library produces zero deterministic validation problems.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use swarm_core::entry_key::entry_key;
use swarm_core::peer::{MediaKind, PeerRequest};
use swarm_media::roots::{MediaRoot, MediaRootAssetType, RootResolver, SharedRootResolver};
use swarm_media::scan::{
    scan_root, scan_roots, scan_roots_scoped, scan_roots_with_options, ScanOptions,
};
use swarm_media::serve::{Body, MediaService};
use swarm_media::store::{EntryRecord, Library};

struct Fixture {
    root: PathBuf,
    library: Arc<Library>,
    _base: PathBuf,
}

async fn fixture(tag: &str) -> Fixture {
    let base = std::env::temp_dir().join(format!("swarm-plex-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("media");
    std::fs::create_dir_all(&root).unwrap();
    let library = Library::open(base.join("library.sqlite").to_str().unwrap())
        .await
        .unwrap();
    Fixture {
        root,
        library: Arc::new(library),
        _base: base,
    }
}

fn write(root: &Path, relative: &str, content: &[u8]) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Every path under `dir`, relative and forward-slashed — the fingerprint
/// used to prove a scan changed nothing on disk.
fn tree(dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                stack.push(path.clone());
            }
            out.insert(
                path.strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    out
}

fn find<'a>(entries: &'a [EntryRecord], relative: &str) -> &'a EntryRecord {
    let key = entry_key(relative);
    entries
        .iter()
        .find(|e| e.entry_key == key)
        .unwrap_or_else(|| panic!("no catalog entry for {relative}"))
}

#[tokio::test]
async fn nested_movie_extras_attach_to_the_feature_and_nearest_category_wins() {
    let fx = fixture("nested-movie-extras").await;
    let feature = "Movie/Movie.mkv";
    let deleted = "Movie/Deleted Scenes/Scene 1.mkv";
    let featurette = "Movie/Featurettes/Making Of.mkv";
    let nested_deleted =
        "Movie/Featurettes/The Movie/Deleted Scenes/Dorm Room Extended.mkv";
    let nested_behind =
        "Movie/Featurettes/Production/Behind The Scenes/Set Tour.mkv";
    for path in [feature, deleted, featurette, nested_deleted, nested_behind] {
        write(&fx.root, path, path.as_bytes());
    }

    scan_root(&fx.library, &fx.root).await.unwrap();
    let entries = fx.library.list().await.unwrap();
    let feature_key = entry_key(feature);
    assert_eq!(entries.iter().filter(|entry| entry.extra_type.is_none()).count(), 1);
    let pending_scrapes = fx.library.missing_scrape().await.unwrap();
    assert_eq!(pending_scrapes.len(), 1, "extras must not enter movie scraping");
    assert_eq!(pending_scrapes[0].entry_key, feature_key);

    for (path, kind, title, category) in [
        (deleted, "deletedScene", "Scene 1", "Deleted Scenes"),
        (featurette, "featurette", "Making Of", "Featurettes"),
        (
            nested_deleted,
            "deletedScene",
            "Dorm Room Extended",
            "Featurettes/The Movie/Deleted Scenes",
        ),
        (
            nested_behind,
            "behindTheScenes",
            "Set Tour",
            "Featurettes/Production/Behind The Scenes",
        ),
    ] {
        let extra = find(&entries, path);
        assert_eq!(extra.parent_entry_key.as_deref(), Some(feature_key.as_str()), "{path}");
        assert_eq!(extra.extra_type.as_deref(), Some(kind), "{path}");
        assert_eq!(extra.extra_title.as_deref(), Some(title), "{path}");
        assert_eq!(extra.extra_category_path.as_deref(), Some(category), "{path}");
        assert_eq!(
            extra.to_catalog_entry().extra_relative_path.as_deref(),
            path.strip_prefix("Movie/"),
            "{path}",
        );
    }
    let (_, catalog) = fx.library.catalog_snapshot().await.unwrap();
    assert_eq!(catalog.iter().filter(|entry| entry.extra_type.is_none()).count(), 1);
    let catalog_extra = catalog
        .iter()
        .find(|entry| entry.extra_title.as_deref() == Some("Dorm Room Extended"))
        .unwrap();
    assert_eq!(catalog_extra.parent_entry_key.as_deref(), Some(feature_key.as_str()));
    assert_eq!(catalog_extra.relative_path.as_deref(), Some(nested_deleted));

    // Rename/move and delete reconciliation uses the normal path-derived
    // scan lifecycle; no stale standalone movie or extra association remains.
    let moved_path = "Movie/Featurettes/Making Of Updated.mkv";
    std::fs::rename(fx.root.join(featurette), fx.root.join(moved_path)).unwrap();
    std::fs::remove_file(fx.root.join(deleted)).unwrap();
    scan_root(&fx.library, &fx.root).await.unwrap();
    let entries = fx.library.list().await.unwrap();
    assert!(entries.iter().all(|entry| entry.relative_path != deleted));
    assert!(entries.iter().all(|entry| entry.relative_path != featurette));
    let moved = find(&entries, moved_path);
    assert_eq!(moved.parent_entry_key.as_deref(), Some(feature_key.as_str()));
    assert_eq!(moved.extra_title.as_deref(), Some("Making Of Updated"));

    let comprehensive = scan_roots_with_options(
        &fx.library,
        &[MediaRoot {
            label: "local".into(),
            path: fx.root.clone(),
            asset_type: Default::default(),
        }],
        None,
        ScanOptions {
            comprehensive_check: true,
            scan_music_tracks: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(comprehensive.unchanged, 4);
    let entries = fx.library.list().await.unwrap();
    assert_eq!(
        find(&entries, moved_path).extra_type.as_deref(),
        Some("featurette")
    );
}

#[tokio::test]
async fn sibling_movie_extras_reclassify_without_changing_files_or_entry_keys() {
    let fx = fixture("sibling-movie-extras").await;
    let feature = "Movies/Bridesmaids (2011)/Bridesmaids.mkv";
    let feature_key = entry_key(feature);
    let mut clips = vec![
        (
            "Movies/Bridesmaids Unrated - Gag Reel (2011)/Bridesmaids.mkv".to_string(),
            "featurette",
        ),
        (
            "Movies/Bridesmaids Unrated - Deleted Scenes (2011)/clip.mkv".to_string(),
            "deletedScene",
        ),
        (
            "Movies/Bridesmaids Unrated - Official Trailer (2011)/clip.mkv".to_string(),
            "trailer",
        ),
    ];
    clips.extend((1..=10).map(|n| {
        (
            format!("Movies/Bridesmaids Unrated - Set Visit {n} (2011)/clip.mkv"),
            "featurette",
        )
    }));
    for (path, _) in &clips {
        write(&fx.root, path, path.as_bytes());
    }

    scan_root(&fx.library, &fx.root).await.unwrap();
    let before = fx.library.list().await.unwrap();
    assert_eq!(before.len(), 13);
    assert!(before.iter().all(|entry| entry.extra_type.is_none()));
    write(&fx.root, feature, b"feature");
    let original_tree = tree(&fx.root);

    let report = scan_root(&fx.library, &fx.root).await.unwrap();
    assert_eq!((report.added, report.updated), (1, 13));
    assert_eq!(tree(&fx.root), original_tree);
    // The desktop rescan runs this path-only repair immediately after walking
    // the filesystem. It must preserve the links resolved by the scan.
    let roots = SharedRootResolver::new(RootResolver::single(fx.root.clone()));
    let repair = fx.library.reclassify_all(&roots).await.unwrap();
    assert_eq!(repair.changed, 0);
    let entries = fx.library.list().await.unwrap();
    let (_, catalog) = fx.library.catalog_snapshot().await.unwrap();
    assert_eq!(catalog.len(), 14);
    assert_eq!(
        catalog
            .iter()
            .filter(|entry| entry.extra_type.is_none())
            .count(),
        1
    );
    let pending = fx.library.missing_scrape().await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].entry_key, feature_key);
    let service = MediaService::new(Arc::clone(&fx.library), fx.root.clone());
    for (path, kind) in &clips {
        let entry = find(&entries, path);
        assert_eq!(
            entry.parent_entry_key.as_deref(),
            Some(feature_key.as_str())
        );
        assert_eq!(entry.extra_type.as_deref(), Some(*kind));
        assert_eq!(entry.fingerprint, find(&before, path).fingerprint);
        let client_entry = catalog
            .iter()
            .find(|item| item.entry_key == entry.entry_key)
            .unwrap();
        assert_eq!(client_entry.relative_path.as_deref(), Some(path.as_str()));
        assert_eq!(
            client_entry.parent_entry_key.as_deref(),
            Some(feature_key.as_str())
        );
        assert_eq!(client_entry.extra_type.as_deref(), Some(*kind));
        let response = service
            .resolve(&PeerRequest {
                path: format!("/media/{}", client_entry.entry_key),
                range: None,
                if_none_match: None,
                playback: None,
                error_report: None,
                like: None,
            })
            .await;
        assert_eq!(response.header.status, 200);
        let Body::File {
            path: served_path, ..
        } = response.body
        else {
            panic!("expected a media file for {path}");
        };
        assert_eq!(std::fs::read(served_path).unwrap(), path.as_bytes());
    }
    assert_eq!(
        scan_root(&fx.library, &fx.root).await.unwrap().unchanged,
        14
    );

    // A second copy anywhere in the library makes the match ambiguous.
    let duplicate = "Other/Bridesmaids (2011)/Bridesmaids.mkv";
    write(&fx.root, duplicate, b"second copy");
    scan_root(&fx.library, &fx.root).await.unwrap();
    let entries = fx.library.list().await.unwrap();
    assert!(entries
        .iter()
        .all(|entry| entry.extra_type.is_none() && entry.parent_entry_key.is_none()));

    std::fs::remove_file(fx.root.join(duplicate)).unwrap();
    scan_root(&fx.library, &fx.root).await.unwrap();
    assert_eq!(
        fx.library
            .list()
            .await
            .unwrap()
            .iter()
            .filter(|entry| entry.extra_type.is_some())
            .count(),
        13
    );
    std::fs::remove_file(fx.root.join(feature)).unwrap();
    scan_root(&fx.library, &fx.root).await.unwrap();
    assert!(fx
        .library
        .list()
        .await
        .unwrap()
        .iter()
        .all(|entry| entry.extra_type.is_none()));
}

#[tokio::test]
async fn scoped_scan_accounts_for_duplicate_movies_in_other_roots() {
    let fx = fixture("scoped-sibling-extras").await;
    let roots = [
        MediaRoot {
            label: "local".into(),
            path: fx.root.join("a"),
            asset_type: MediaRootAssetType::Movies,
        },
        MediaRoot {
            label: "archive".into(),
            path: fx.root.join("b"),
            asset_type: MediaRootAssetType::Movies,
        },
    ];
    let movie = "Film (2024)/Film.mkv";
    let clip = "Film - Trailer (2024)/clip.mkv";
    write(&roots[0].path, movie, b"first copy");
    write(&roots[0].path, clip, b"trailer");
    write(&roots[1].path, movie, b"second copy");
    scan_roots(&fx.library, &roots, None).await.unwrap();
    scan_roots_scoped(&fx.library, &roots[..1], true, None)
        .await
        .unwrap();
    let entries = fx.library.list().await.unwrap();
    assert!(find(&entries, &format!("local/{clip}"))
        .extra_type
        .is_none());
}

#[tokio::test]
async fn typed_show_root_repairs_and_nests_show_and_season_extras() {
    let fx = fixture("typed-show-extras").await;
    let episode = "Aqua Teen Hunger Force/Season 1/Aqua Teen Hunger Force S01E01.mkv";
    let show_extra =
        "Aqua Teen Hunger Force/Featurettes/The Movie/Deleted Scenes/Dorm Room Extended.mkv";
    let season_extra = "Aqua Teen Hunger Force/Season 1/Featurettes/Making Of.mkv";
    for path in [episode, show_extra, season_extra] {
        write(&fx.root, path, path.as_bytes());
    }

    // Start with the legacy/mixed-root interpretation, then exercise the
    // same repair operation exposed by "Fix classifications" in the UI.
    scan_root(&fx.library, &fx.root).await.unwrap();
    assert_eq!(find(&fx.library.list().await.unwrap(), show_extra).kind, MediaKind::Movie);

    let roots = SharedRootResolver::new(RootResolver::new(vec![MediaRoot {
        label: "shows".into(),
        path: fx.root.clone(),
        asset_type: MediaRootAssetType::Shows,
    }]));
    let report = fx.library.reclassify_all(&roots).await.unwrap();
    assert!(report.changed >= 2);

    let entries = fx.library.list().await.unwrap();
    let show_extra = find(&entries, show_extra);
    assert_eq!(show_extra.kind, MediaKind::Episode);
    assert_eq!(show_extra.show_title.as_deref(), Some("Aqua Teen Hunger Force"));
    assert_eq!(show_extra.season, Some(0));
    assert_eq!(show_extra.extra_type.as_deref(), Some("deletedScene"));
    assert_eq!(show_extra.extra_title.as_deref(), Some("Dorm Room Extended"));

    let season_extra = find(&entries, season_extra);
    assert_eq!(season_extra.kind, MediaKind::Episode);
    assert_eq!(season_extra.show_title.as_deref(), Some("Aqua Teen Hunger Force"));
    assert_eq!(season_extra.season, Some(1));
    assert_eq!(season_extra.extra_type.as_deref(), Some("featurette"));
}

#[tokio::test]
async fn a_representative_plex_movie_library_scans_unchanged() {
    let fx = fixture("movies").await;

    // 1. Movie in its own folder with the full local-asset set.
    write(
        &fx.root,
        "Movies/Blade Runner (1982)/Blade Runner (1982).mkv",
        b"v",
    );
    for asset in [
        "movie.nfo",
        "poster.jpg",
        "background.jpg",
        "logo.png",
        "Blade Runner (1982).en.srt",
    ] {
        write(
            &fx.root,
            &format!("Movies/Blade Runner (1982)/{asset}"),
            b"x",
        );
    }

    // 2. Loose movie in the library root (Plex accepts this).
    write(&fx.root, "Movies/Sintel (2010).mkv", b"v");

    // 3. Plex agent id + edition tokens in the name.
    write(
        &fx.root,
        "Movies/Dune (2021) {edition-IMAX Enhanced} {tmdb-438631}/Dune (2021) {edition-IMAX Enhanced} {tmdb-438631}.mkv",
        b"v",
    );

    // 4. Extras: a canonical extras folder AND a filename-suffix extra.
    write(
        &fx.root,
        "Movies/Big Buck Bunny (2008)/Big Buck Bunny (2008).mkv",
        b"v",
    );
    write(
        &fx.root,
        "Movies/Big Buck Bunny (2008)/Behind The Scenes/The Peach Open Movie.mkv",
        b"v",
    );
    write(
        &fx.root,
        "Movies/Big Buck Bunny (2008)/Big Buck Bunny (2008)-trailer.mkv",
        b"v",
    );

    let before = tree(&fx.root);
    let report = scan_roots(&fx.library, &[MediaRoot { label: "local".into(), path: fx.root.clone(), asset_type: Default::default() }], None)
        .await
        .unwrap();
    assert_eq!(tree(&fx.root), before, "the scan must not touch the filesystem");
    assert!(
        report.validation_issues.is_empty(),
        "a valid Plex movie library must produce no validation problems: {:#?}",
        report.validation_issues
    );

    let entries = fx.library.list().await.unwrap();
    // The sidecars (.nfo/.jpg/.png/.srt) never became catalog entries.
    assert!(entries.iter().all(|e| e.kind != MediaKind::Track));
    assert_eq!(entries.iter().filter(|e| e.kind == MediaKind::Movie).count(), 6);

    let blade = find(&entries, "Movies/Blade Runner (1982)/Blade Runner (1982).mkv");
    assert_eq!(blade.title, "Blade Runner");
    assert_eq!(blade.year, Some(1982));

    let dune = find(
        &entries,
        "Movies/Dune (2021) {edition-IMAX Enhanced} {tmdb-438631}/Dune (2021) {edition-IMAX Enhanced} {tmdb-438631}.mkv",
    );
    assert_eq!(dune.title, "Dune", "Plex tokens are stripped from the title");
    assert_eq!(dune.year, Some(2021));

    let trailer = find(
        &entries,
        "Movies/Big Buck Bunny (2008)/Big Buck Bunny (2008)-trailer.mkv",
    );
    assert_eq!(trailer.title, "Big Buck Bunny");

    // The subtitle beside the feature attached to it.
    let blade_subs = fx
        .library
        .subtitle_tracks(&entry_key(
            "Movies/Blade Runner (1982)/Blade Runner (1982).mkv",
        ))
        .await
        .unwrap();
    assert_eq!(blade_subs.len(), 1);
    assert_eq!(blade_subs[0].language, "en");
    assert_eq!(blade_subs[0].source, "external");
}

#[tokio::test]
async fn a_representative_plex_tv_library_scans_unchanged() {
    let fx = fixture("tv").await;

    // Show folder assets (ignored as sidecars).
    for asset in ["tvshow.nfo", "poster.jpg", "background.jpg", "theme.mp3"] {
        write(&fx.root, &format!("TV/Firefly (2002)/{asset}"), b"x");
    }
    // Season 01, ordinary + multi-episode file.
    write(
        &fx.root,
        "TV/Firefly (2002)/Season 01/Firefly (2002) - S01E01 - Serenity.mkv",
        b"v",
    );
    write(
        &fx.root,
        "TV/Firefly (2002)/Season 01/Firefly (2002) - S01E02-E03 - The Train Job.mkv",
        b"v",
    );
    // Specials (== Season 00) with a Plex extras folder inside it.
    write(
        &fx.root,
        "TV/Firefly (2002)/Specials/Firefly (2002) - S00E01 - Here's How It Was.mkv",
        b"v",
    );
    write(
        &fx.root,
        "TV/Firefly (2002)/Season 00/Deleted Scenes/Objects in Space.mkv",
        b"v",
    );
    // Subtitles: a /Subs folder for one episode, /Subtitles for another,
    // forced + SDH qualifiers, 3-letter language code.
    write(
        &fx.root,
        "TV/Firefly (2002)/Season 01/Subs/Firefly (2002) - S01E01 - Serenity.en.forced.srt",
        b"1\n00:00:01,000 --> 00:00:02,000\nx\n",
    );
    write(
        &fx.root,
        "TV/Firefly (2002)/Season 01/Subtitles/Firefly (2002) - S01E02-E03 - The Train Job.eng.sdh.srt",
        b"1\n00:00:01,000 --> 00:00:02,000\nx\n",
    );

    let before = tree(&fx.root);
    let report = scan_root(&fx.library, &fx.root).await.unwrap();
    assert_eq!(tree(&fx.root), before, "the scan must not touch the filesystem");
    assert!(
        report.validation_issues.is_empty(),
        "a valid Plex TV library must produce no validation problems: {:#?}",
        report.validation_issues
    );

    let entries = fx.library.list().await.unwrap();
    let episodes: Vec<_> = entries
        .iter()
        .filter(|e| e.kind == MediaKind::Episode)
        .collect();
    assert_eq!(episodes.len(), 4);
    assert!(
        episodes
            .iter()
            .all(|e| e.show_title.as_deref() == Some("Firefly")),
        "every episode groups under the same show: {:#?}",
        episodes.iter().map(|e| &e.show_title).collect::<Vec<_>>()
    );

    let s1e1 = find(
        &entries,
        "TV/Firefly (2002)/Season 01/Firefly (2002) - S01E01 - Serenity.mkv",
    );
    assert_eq!((s1e1.season, s1e1.episode), (Some(1), Some(1)));

    let multi = find(
        &entries,
        "TV/Firefly (2002)/Season 01/Firefly (2002) - S01E02-E03 - The Train Job.mkv",
    );
    assert_eq!((multi.season, multi.episode), (Some(1), Some(2)));

    let special = find(
        &entries,
        "TV/Firefly (2002)/Specials/Firefly (2002) - S00E01 - Here's How It Was.mkv",
    );
    assert_eq!(special.season, Some(0));

    let deleted = find(
        &entries,
        "TV/Firefly (2002)/Season 00/Deleted Scenes/Objects in Space.mkv",
    );
    assert_eq!(deleted.season, Some(0));

    // Both subtitle folders resolved to the media beside them.
    let s1e1_subs = fx
        .library
        .subtitle_tracks(&s1e1.entry_key)
        .await
        .unwrap();
    assert_eq!(s1e1_subs.len(), 1, "the /Subs folder attached the forced track");
    assert_eq!(s1e1_subs[0].language, "en");
    assert!(s1e1_subs[0].label.to_lowercase().contains("forced"));

    let multi_subs = fx
        .library
        .subtitle_tracks(&multi.entry_key)
        .await
        .unwrap();
    assert_eq!(multi_subs.len(), 1, "the /Subtitles folder attached the SDH track");
    assert_eq!(multi_subs[0].language, "en");
    assert!(multi_subs[0].label.to_uppercase().contains("SDH"));
}

#[tokio::test]
async fn a_representative_plex_music_library_scans_unchanged() {
    let fx = fixture("music").await;

    write(
        &fx.root,
        "Music/Boards of Canada/Music Has the Right to Children/01 - Wildlife Analysis.flac",
        b"a",
    );
    write(
        &fx.root,
        "Music/Boards of Canada/Music Has the Right to Children/02 - An Eagle in Your Mind.flac",
        b"a",
    );
    for asset in ["cover.jpg", "artist.jpg", "01 - Wildlife Analysis.lrc"] {
        write(
            &fx.root,
            &format!("Music/Boards of Canada/Music Has the Right to Children/{asset}"),
            b"x",
        );
    }

    let before = tree(&fx.root);
    let report = scan_root(&fx.library, &fx.root).await.unwrap();
    assert_eq!(tree(&fx.root), before);
    assert!(
        report.validation_issues.is_empty(),
        "music must not be judged by movie/TV rules: {:#?}",
        report.validation_issues
    );

    let entries = fx.library.list().await.unwrap();
    let tracks: Vec<_> = entries
        .iter()
        .filter(|e| e.kind == MediaKind::Track)
        .collect();
    assert_eq!(tracks.len(), 2);
    for t in &tracks {
        assert_eq!(t.artist.as_deref(), Some("Boards of Canada"));
        assert_eq!(t.album.as_deref(), Some("Music Has the Right to Children"));
    }
}

#[tokio::test]
async fn a_genuinely_malformed_file_is_reported_with_a_plex_compatible_fix() {
    let fx = fixture("malformed").await;
    // Media extension, but no title/marker/structure Plex could ever use.
    write(&fx.root, "Movies/________.mkv", b"v");
    // A real episode dumped loose with no Season folder — Plex would fail
    // to place it under a season.
    write(&fx.root, "TV/The Wire/The.Wire.S01E01.mkv", b"v");

    let report = scan_root(&fx.library, &fx.root).await.unwrap();
    assert!(
        report.validation_issues.len() >= 2,
        "both problems are reported: {:#?}",
        report.validation_issues
    );
    for issue in &report.validation_issues {
        assert!(!issue.problem.is_empty());
        assert!(!issue.expected.is_empty());
        assert!(!issue.recommended_fix.is_empty());
    }
    assert!(report
        .validation_issues
        .iter()
        .any(|i| i.current_path.ends_with("The.Wire.S01E01.mkv")
            && i.problem.contains("Season")));
}
