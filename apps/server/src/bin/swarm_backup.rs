//! Headless backup/restore for the SWARM media server (issue #566).
//!
//! Same archive format as the GUI path (`swarm_server::backup`) — archives
//! are interchangeable between the two.
//!
//! Usage:
//! ```text
//! swarm-backup [--data-dir <dir>] backup --out <file.swarmbak>
//! swarm-backup [--data-dir <dir>] restore <file.swarmbak> [--map-root LABEL=PATH ...] [--file-only-secrets]
//! ```
//! Enter the password at the hidden prompt or set `SWARM_BACKUP_PASSWORD`. Restore refuses to run while the GUI server owns
//! the data dir (a `server.lock` marker written by the GUI while running).

use std::collections::HashMap;
use std::path::PathBuf;

fn usage() -> ! {
    eprintln!(
        "usage:\n  swarm-backup [--data-dir <dir>] backup --out <archive>\n  \
         swarm-backup [--data-dir <dir>] restore <archive> [--map-root LABEL=PATH] [--map-label OLD=NEW]\n\
         Restore uses the desktop file store for the default install and the keyring for custom installs.\n\
         Use --file-only-secrets or --keyring-secrets to select the store explicitly.\n\
         Enter the password at the prompt or set SWARM_BACKUP_PASSWORD."
    );
    std::process::exit(2);
}

fn read_password(confirm: bool) -> String {
    if let Ok(password) = std::env::var("SWARM_BACKUP_PASSWORD") {
        if !password.is_empty() {
            return password;
        }
    }
    let prompt = |message| {
        rpassword::prompt_password(message).unwrap_or_else(|_| {
            eprintln!("Cannot read from a terminal. Set SWARM_BACKUP_PASSWORD for unattended use.");
            std::process::exit(2);
        })
    };
    let password = prompt("Backup password: ");
    if confirm && prompt("Repeat password: ") != password {
        eprintln!("Passwords do not match.");
        std::process::exit(2);
    }
    password
}

#[tokio::main]
async fn main() {
    let mut data_dir = None;
    let mut out = None;
    let mut file_only_secrets = None;
    let mut positional = Vec::new();
    let mut map_roots = HashMap::new();
    let mut map_labels = HashMap::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => data_dir = Some(PathBuf::from(args.next().unwrap_or_else(|| usage()))),
            "--out" => out = Some(PathBuf::from(args.next().unwrap_or_else(|| usage()))),
            "--file-only-secrets" => file_only_secrets = Some(true),
            "--keyring-secrets" => file_only_secrets = Some(false),
            "--map-root" | "--map-label" => {
                let pair = args.next().unwrap_or_else(|| usage());
                let (key, value) = pair.split_once('=').unwrap_or_else(|| usage());
                if key.is_empty() || value.is_empty() {
                    usage();
                }
                let map = if arg == "--map-root" {
                    &mut map_roots
                } else {
                    &mut map_labels
                };
                map.insert(key.to_owned(), value.to_owned());
            }
            flag if flag.starts_with('-') => usage(),
            _ => positional.push(arg),
        }
    }
    let desktop_dir = dirs::data_dir().map(|dir| dir.join("app.swarm.server"));
    let data_dir = data_dir
        .or_else(|| desktop_dir.clone())
        .unwrap_or_else(|| usage());
    let desktop_store = desktop_dir.as_ref() == Some(&data_dir);
    let words: Vec<_> = positional.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["backup"] if map_roots.is_empty() && map_labels.is_empty() => {
            let out = out.unwrap_or_else(|| usage());
            let password = read_password(true);
            if password.is_empty() {
                eprintln!("password must not be empty");
                std::process::exit(2);
            }
            match swarm_server::backup::create_backup_with_store(
                &data_dir,
                &out,
                &password,
                None,
                file_only_secrets.unwrap_or(false),
            )
            .await
            {
                Ok(manifest) => {
                    println!(
                        "backup complete: {} files, fingerprint {}",
                        manifest.files.len(),
                        manifest.identity_fingerprint
                    );
                }
                Err(err) => {
                    eprintln!("backup failed: {err}");
                    std::process::exit(1);
                }
            }
        }
        ["restore", archive] if out.is_none() => {
            if swarm_server::backup::server_lock_held(&data_dir) {
                eprintln!(
                    "refusing to restore: the GUI server appears to be running against this data dir. \
                     Quit the SWARM media server first, then retry."
                );
                std::process::exit(3);
            }
            let password = read_password(false);
            let options = swarm_server::backup::RestoreOptions {
                root_map: map_roots,
                label_map: map_labels,
                file_only_secrets: file_only_secrets.unwrap_or(desktop_store),
                skip_safety_copy: false,
            };
            let result = async {
                let staged = swarm_server::backup::stage_restore(std::path::Path::new(archive), &password, None, None).await?;
                let _lock = swarm_server::backup::lock_install(&data_dir).unwrap_or_else(|err| {
                    eprintln!("Cannot lock the server data for import: {err}. Quit the media server first.");
                    std::process::exit(3);
                });
                swarm_server::backup::apply_staged_restore(&staged, &data_dir, &options, None).await
            }.await;
            match result {
                Ok((manifest, roots)) => {
                    if manifest.server_version != env!("CARGO_PKG_VERSION") {
                        eprintln!(
                            "note: backup was made by server {} (this build is {}); \
                             databases upgrade automatically on next start",
                            manifest.server_version,
                            env!("CARGO_PKG_VERSION")
                        );
                    }
                    println!(
                        "restore complete: fingerprint {}",
                        manifest.identity_fingerprint
                    );
                    let mut missing = false;
                    for (label, path, ok) in swarm_server::backup::check_roots_health(&roots) {
                        println!(
                            "root '{}': {} ({})",
                            label,
                            path,
                            if ok { "reachable" } else { "MISSING" }
                        );
                        missing |= !ok;
                    }
                    if missing {
                        eprintln!("some media roots are not reachable — remap with --map-root and restore again");
                    }
                }
                Err(err) => {
                    eprintln!("restore failed: {err}");
                    std::process::exit(1);
                }
            }
        }
        _ => usage(),
    }
}
