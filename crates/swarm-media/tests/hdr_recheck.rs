//! #779: a HEVC file already in the library without an HDR answer is asked
//! about again by the next scan, so Dolby Vision is not sent to an SDR screen.
//!
//! Its own test binary: `SWARM_FFPROBE_PATH` is process wide.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use swarm_media::scan::scan_root;
use swarm_media::store::Library;

fn fake_ffprobe(path: &std::path::Path, side_data: &str) {
    let answer = format!(
        r#"{{"streams":[{{"codec_type":"video","codec_name":"hevc","width":3840,"height":2160{side_data}}}]}}"#
    );
    std::fs::write(path, format!("#!/bin/sh\ncat <<'EOF'\n{answer}\nEOF\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn an_unchanged_hevc_file_without_an_hdr_answer_is_rechecked() {
    let dir = std::env::temp_dir().join(format!("swarm-hdr-recheck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let media = dir.join("media");
    std::fs::create_dir_all(&media).unwrap();
    std::fs::write(media.join("film.mp4"), b"media").unwrap();
    let ffprobe = dir.join("ffprobe");
    std::env::set_var("SWARM_FFPROBE_PATH", &ffprobe);
    let library = Library::open(dir.join("library.sqlite").to_str().unwrap())
        .await
        .unwrap();

    for (label, side_data, expected) in [
        ("Dolby Vision 5", r#","side_data_list":[{"dv_profile":5}]"#, true),
        ("untagged SDR", "", false),
    ] {
        fake_ffprobe(&ffprobe, side_data);
        scan_root(&library, &media).await.unwrap();
        // The record an older server stored for this file: no HDR answer.
        let mut entry = library.list().await.unwrap().remove(0);
        entry.video.as_mut().unwrap().hdr = None;
        library.upsert(&entry).await.unwrap();

        scan_root(&library, &media).await.unwrap();

        let video = library.list().await.unwrap().remove(0).video.unwrap();
        assert_eq!(video.hdr, Some(expected), "{label}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
