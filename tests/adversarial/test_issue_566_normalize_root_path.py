#!/usr/bin/env python3
"""Issue #566 (Backup & Import), cross-platform: root-path translation must
not mangle Unix network paths.

Quoted requirement: "Cross-platform: ... Path translation in the root remap
step (drive letters and separators)."

`normalize_root_path` in `apps/server/src/backup.rs` promises, in its own
comment, that a pasted UNC path stays valid on Unix mounts:

    // UNC `//server/share` stays valid on Unix mounts; collapse runs.

but the loop right below it collapses *every* `//` run, turning
`//server/share` into `/server/share` — a different path (POSIX reserves a
leading exactly-two-slash prefix as implementation-defined, commonly a
network path). A Mac -> Linux round trip that remaps a root onto a
double-slash mount path silently points the library at the wrong place.

This test compiles the REAL function verbatim out of `backup.rs` with the
system `rustc` (the function is dependency-free `std`-only code, so no cargo
build is needed) and runs translation cases against it. It fails while the
compiled function mangles the UNC form.
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BACKUP_RS = ROOT / "apps/server/src/backup.rs"

CASES: list[tuple[str, str]] = [
    # (raw input, expected normalized path on a Unix host)
    ("//server/share", "//server/share"),
    ("//server/share/movies", "//server/share/movies"),
    ("C:\\media\\movies", "/media/movies"),
    ("C:/media/movies", "/media/movies"),
    ("D:\\", "/"),
    ("/Volumes/new-machine/media", "/Volumes/new-machine/media"),
    ("/mnt/old-machine/media", "/mnt/old-machine/media"),
    ("  /mnt/spaced/media  ", "/mnt/spaced/media"),
]

DRIVER = """
fn main() {
    let cases: &[(&str, &str)] = &[
%s
    ];
    let mut failed = 0;
    for (input, expected) in cases {
        let got = normalize_root_path(input);
        if got != *expected {
            println!("MISMATCH {input:?} -> {got:?} (expected {expected:?})");
            failed += 1;
        } else {
            println!("OK {input:?} -> {got:?}");
        }
    }
    if failed > 0 {
        std::process::exit(1);
    }
}
"""


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def extract_function() -> str:
    text = BACKUP_RS.read_text()
    start = text.find("pub fn normalize_root_path")
    if start == -1:
        fail("normalize_root_path not found in apps/server/src/backup.rs")
    # The function is the only item here using `#[cfg(windows)]` blocks; take
    # through its closing brace at column 0.
    end = text.find("\n}\n", start)
    if end == -1:
        fail("could not find the end of normalize_root_path")
    fn_text = text[start : end + len("\n}\n")]
    if "cfg(windows)" not in fn_text or "cfg(not(windows))" not in fn_text:
        fail("extracted normalize_root_path looks truncated")
    return fn_text.replace(
        "pub fn normalize_root_path", "fn normalize_root_path", 1
    )


def main() -> None:
    print("Testing issue #566: root path translation (real function)...")
    fn_text = extract_function()

    def rust_str(value: str) -> str:
        return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'

    rows = "\n".join(
        f"        ({rust_str(i)}, {rust_str(e)})," for i, e in CASES
    )
    with tempfile.TemporaryDirectory(prefix="adv566-norm-") as temp:
        src = Path(temp) / "norm_check.rs"
        exe = Path(temp) / "norm_check"
        src.write_text(fn_text + DRIVER % rows)
        build = subprocess.run(
            ["rustc", "-O", str(src), "-o", str(exe)],
            capture_output=True,
            text=True,
        )
        if build.returncode != 0:
            fail(f"rustc could not compile normalize_root_path:\n{build.stderr}")
        run = subprocess.run(
            [str(exe)], capture_output=True, text=True
        )
        print(run.stdout, end="")
        if run.returncode != 0:
            fail(
                "normalize_root_path mangled a remap path "
                "(quoted requirement: cross-platform 'Path translation in "
                "the root remap step (drive letters and separators)')"
            )
    print("PASS: issue #566 root path translation")


if __name__ == "__main__":
    main()
