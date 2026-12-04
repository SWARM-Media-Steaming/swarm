//! Headless backup/restore for the SWARM media server (issue #566).
//!
//! Same archive format as the GUI path (`swarm_server::backup`) — archives
//! are interchangeable between the two.
//!
//! Usage:
//! ```text
//! swarm-backup --data-dir <dir> backup --out <file.swarmbak>
//! swarm-backup --data-dir <dir> restore <file.swarmbak> [--map-root LABEL=PATH ...] [--file-only-secrets]
//! ```
//! The password comes from `--password`, the `SWARM_BACKUP_PASSWORD`
//! environment variable, or an interactive prompt (never a command-line
//! fallback that logs it). Restore refuses to run while the GUI server owns
//! the data dir (a `server.lock` marker written by the GUI while running).

use std::collections::HashMap;
use std::path::PathBuf;

fn usage() -> ! {
    eprintln!(
        "usage:\n  \
         swarm-backup --data-dir <dir> backup --out <file.swarmbak> [--password <pw>]\n  \
         swarm-backup --data-dir <dir> restore <file.swarmbak> [--password <pw>]\n    \
         [--map-root LABEL=PATH ...] [--map-label OLD=NEW ...] [--file-only-secrets]"
    );
    std::process::exit(2);
}

fn read_password(flag: Option<&str>) -> String {
    if let Some(pw) = flag {
        return pw.to_string();
    }
    if let Ok(pw) = std::env::var("SWARM_BACKUP_PASSWORD") {
        if !pw.is_empty() {
            return pw;
        }
    }
    // Interactive prompt without echo when stdin is a terminal.
    eprint!("Backup password: ");
    let _ = std::io::Write::flush(&mut std::io::stderr());
    rpassword_prompt().unwrap_or_default()
}

#[cfg(unix)]
fn rpassword_prompt() -> Option<String> {
    // Minimal no-echo prompt without a new dependency: `stty -echo` around
    // a line read, echo restored even if the read fails.
    use std::os::unix::io::AsRawFd;
    let _ = std::io::stdin().as_raw_fd();
    let off = std::process::Command::new("stty").arg("-echo").status();
    let mut line = String::new();
    let read = std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line);
    let _ = std::process::Command::new("stty").arg("echo").status();
    eprintln!();
    if off.is_ok() && read.is_ok() {
        Some(line.trim_end_matches(['\r', '\n']).to_string())
    } else {
        None
    }
}

#[cfg(not(unix))]
fn rpassword_prompt() -> Option<String> {
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line).ok()?;
    Some(line.trim_end_matches(['\r', '\n']).to_string())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut data_dir: Option<PathBuf> = None;
    let mut password_flag: Option<String> = None;
    let mut file_only_secrets = false;
    let mut positional: Vec<String> = Vec::new();
    let mut map_roots: HashMap<String, String> = HashMap::new();
    let mut map_labels: HashMap<String, String> = HashMap::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--data-dir" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                data_dir = Some(PathBuf::from(&args[i]));
            }
            "--password" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                password_flag = Some(args[i].clone());
            }
            "--out" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                positional.push(format!("--out={}", args[i]));
            }
            "--file-only-secrets" => file_only_secrets = true,
            "--map-root" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                let (label, path) = args[i].split_once('=').unwrap_or((args[i].as_str(), ""));
                if label.is_empty() || path.is_empty() {
                    usage();
                }
                map_roots.insert(label.to_string(), path.to_string());
            }
            "--map-label" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                let (old, new) = args[i].split_once('=').unwrap_or((args[i].as_str(), ""));
                if old.is_empty() || new.is_empty() {
                    usage();
                }
                map_labels.insert(old.to_string(), new.to_string());
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    let Some(data_dir) = data_dir else { usage() };
    if positional.is_empty() {
        usage();
    }
    match positional[0].as_str() {
        "backup" => {
            let out = positional
                .iter()
                .find_map(|a| a.strip_prefix("--out="))
                .unwrap_or_else(|| {
                    eprintln!("backup needs --out <file.swarmbak>");
                    std::process::exit(2);
                });
            let password = read_password(password_flag.as_deref());
            if password.is_empty() {
                eprintln!("password must not be empty");
                std::process::exit(2);
            }
            match swarm_server::backup::create_backup(&data_dir, &PathBuf::from(out), &password, None)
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
        "restore" => {
            if positional.len() < 2 {
                eprintln!("restore needs an archive path");
                std::process::exit(2);
            }
            if swarm_server::backup::server_lock_held(&data_dir) {
                eprintln!(
                    "refusing to restore: the GUI server appears to be running against this data dir. \
                     Quit the SWARM media server first, then retry."
                );
                std::process::exit(3);
            }
            let password = read_password(password_flag.as_deref());
            let options = swarm_server::backup::RestoreOptions {
                root_map: map_roots,
                label_map: map_labels,
                file_only_secrets,
                skip_safety_copy: false,
            };
            match swarm_server::backup::restore_backup(
                &PathBuf::from(&positional[1]),
                &password,
                &data_dir,
                &options,
                None,
            )
            .await
            {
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
                    for root in &roots {
                        let ok = std::path::Path::new(&root.path).is_dir();
                        println!(
                            "root '{}': {} ({})",
                            root.label,
                            root.path,
                            if ok { "reachable" } else { "MISSING" }
                        );
                        missing |= !ok;
                    }
                    if missing {
                        eprintln!("some media roots are not reachable — remap with --map-root and restore again");
                    }
                }
                Err(err) => {
                    eprintln!("restore failed (target left untouched): {err}");
                    std::process::exit(1);
                }
            }
        }
        _ => usage(),
    }
}
