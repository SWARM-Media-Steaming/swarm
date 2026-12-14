"""Issue #614 security regression: the demo droplet's root updater must not
trust, or write through, a file that the internet-facing server's own account
controls (CWE-59, link following; CWE-807, a security decision based on
untrusted input).

On the demo droplet SWARM Server runs as an unprivileged account
(swarm-demo-server.service, `User=swarm`) and answers the whole internet on
UDP 443. deploy/demo/droplet/bootstrap.sh gives that account its home folder.
The daily root updater (deploy/demo/droplet/install_server.sh, started by
swarm-demo-update.service) keeps the version it installed in a file inside that
folder: it reads the file to decide whether to update, and writes it back with
a plain shell redirect. Whoever runs code as the server's account can then:

* write a high version into the file, and root never installs another stable
  release, so the issue's "the demo server never falls behind the TV app"
  stops holding for good; or
* replace the file with a symlink, and root creates any file on the machine
  (for example /etc/sudoers.d/x or /etc/nologin to lock the operator out, or
  /etc/apt/apt.conf.d/x to stop unattended OS security updates).

How the test works, with no network, no root and nothing installed:
the real install_server.sh runs under bash. Machine paths under /etc, /var,
/run (and a few other system roots) are moved into a scratch folder, and curl,
minisign, apt-get, dpkg, dpkg-deb, dpkg-query, systemctl, flock and chown are
local stand-ins that serve a fake stable release and record what was installed.
The folders the server's account owns are read from bootstrap.sh, and the
account name from the server's systemd unit. A first install records whatever
the updater keeps. The test then tampers with every file the updater left inside
a folder that account owns, the way that account could, publishes a newer
stable release and runs the updater again.

Run: python3 -B tests/adversarial/security/issue_614_demo/test_installer_state_outside_server_account.py
Needs python3 and bash.
"""
import base64
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True

REPO = Path(__file__).resolve().parents[4]
DROPLET = REPO / "deploy" / "demo" / "droplet"
INSTALLER = DROPLET / "install_server.sh"
BOOTSTRAP = DROPLET / "bootstrap.sh"
TERRAFORM = REPO / "deploy" / "terraform" / "digitalocean"
TEMPLATE = TERRAFORM / "demo-cloud-init.yaml.tftpl"
PACKAGE = "swarm-server"
# Only checked to be executable by the updater; it is never run.
PROGRAM = "/usr/bin/true"
STUBBED = ("curl", "minisign", "apt-get", "apt", "dpkg", "dpkg-deb", "dpkg-query", "systemctl", "flock", "chown")
MACHINE_ROOTS = ("etc", "var", "run", "opt", "srv", "home", "root", "tmp", "mnt", "boot", "usr/local")


# ---------------------------------------------------------------------------
# What the repository says


def unit_block(unit):
    text = TEMPLATE.read_text()
    match = re.search(rf"path: /etc/systemd/system/{re.escape(unit)}\n(.*?)(?=\n  - path:|\n\S)", text, re.S)
    assert match, f"{unit} is not in {TEMPLATE.name}"
    return match.group(1)


def server_account():
    match = re.search(r"^\s*User=(\S+)\s*$", unit_block("swarm-demo-server.service"), re.M)
    assert match, "swarm-demo-server.service names no User="
    return match.group(1)


def updater_environment():
    """The update unit's Environment= lines, rendered with demo.tf's defaults."""
    demo_tf = (TERRAFORM / "demo.tf").read_text()
    defaults = dict(re.findall(r'variable\s+"demo_(\w+)"\s*\{[^}]*?default\s*=\s*"([^"]*)"', demo_tf, re.S))
    environment = {}
    for key, value in re.findall(r"^\s*Environment=([A-Za-z_]\w*)=(.*?)\s*$", unit_block("swarm-demo-update.service"), re.M):
        environment[key] = re.sub(r"\$\{(\w+)\}", lambda m: defaults.get(m.group(1), m.group(0)), value)
    return environment


def _words(line):
    lexer = shlex.shlex(line, posix=True, punctuation_chars=True)
    lexer.whitespace_split = True
    try:
        return list(lexer)
    except ValueError:
        return []


def _expand(word, variables):
    return re.sub(r"\$\{?(\w+)\}?", lambda m: variables.get(m.group(1), m.group(0)), word)


def _positional(words, valued):
    values, flags, index = [], set(), 0
    while index < len(words):
        word = words[index]
        if word in valued:
            flags.add(word)
            values.append((word, words[index + 1] if index + 1 < len(words) else ""))
            index += 2
            continue
        if word.startswith("--") and "=" in word:
            name, _, value = word.partition("=")
            flags.add(name)
            values.append((name, value))
        elif word.startswith("-") and len(word) > 1:
            flags.add(word)
        else:
            values.append((None, word))
        index += 1
    return flags, values


def server_account_folders(account):
    """Folders bootstrap.sh (run as root) leaves owned by the server's account:
    its home when useradd creates it, and every `install -d -o <account>` or
    `chown <account>` target, unless a later `install -d` or `chown` gives the
    folder back to another owner."""
    variables, owned = {}, {}

    def own(paths, mine):
        for path in paths:
            owned.pop(path, None)
            if mine:
                owned[path] = True

    for raw in BOOTSTRAP.read_text().splitlines():
        words = [_expand(word, variables) for word in _words(raw)]
        if len(words) == 1 and re.fullmatch(r"[A-Za-z_]\w*=.*", words[0]):
            name, _, value = words[0].partition("=")
            variables[name] = value
            continue
        command = []
        for word in words + [";"]:
            if word in (";", "&&", "||", "|", "&"):
                while command and command[0] in ("if", "then", "do", "else", "elif", "!", "time", "exec"):
                    command.pop(0)
                if command and command[0] == "useradd":
                    flags, values = _positional(
                        command[1:],
                        {"-d", "--home-dir", "-s", "--shell", "-u", "--uid", "-g", "--gid", "-G", "--groups", "-c",
                         "--comment", "-b", "--base-dir", "-e", "--expiredate", "-f", "--inactive", "-K", "--key",
                         "-p", "--password", "-R", "--root", "-P", "--prefix", "-Z", "--selinux-user"},
                    )  # fmt: skip
                    login = [v for name, v in values if name is None]
                    home = [v for name, v in values if name in ("-d", "--home-dir")]
                    if login and login[-1] == account and flags & {"-m", "--create-home"}:
                        own([home[-1] if home else f"/home/{account}"], True)
                elif command and command[0] == "install":
                    flags, values = _positional(
                        command[1:],
                        {"-o", "--owner", "-g", "--group", "-m", "--mode", "-t", "--target-directory", "-S", "--suffix"},
                    )
                    owner = [v for name, v in values if name in ("-o", "--owner")]
                    if flags & {"-d", "--directory"}:
                        # Without -o the folder belongs to root, who runs bootstrap.sh.
                        own([v for name, v in values if name is None], bool(owner) and owner[-1] == account)
                elif command and command[0] == "chown":
                    _flags, values = _positional(command[1:], {"--from", "--reference"})
                    targets = [v for name, v in values if name is None]
                    if targets:
                        own(targets[1:], re.split(r"[:.]", targets[0])[0] == account)
                command = []
            elif word not in (">", ">>", "<", "2>", "2>>") and not re.fullmatch(r"/dev/(null|stderr|stdout)", word):
                command.append(word)
    return sorted(path for path in owned if path.startswith("/"))


# ---------------------------------------------------------------------------
# Local stand-ins for the commands the updater runs as root

STUB_SOURCE = r'''
import json, os, re, sys

NAME = os.path.basename(sys.argv[0])
ARGS = sys.argv[1:]
STATE = os.environ["DEMO_TEST_STUB_STATE"]
DB = os.path.join(STATE, "dpkg-db.json")


def log(**extra):
    with open(os.path.join(STATE, "calls.jsonl"), "a") as out:
        out.write(json.dumps(dict(cmd=NAME, args=ARGS, **extra)) + "\n")


def database():
    try:
        with open(DB) as handle:
            return json.load(handle)
    except FileNotFoundError:
        return {}


def control(deb):
    fields = {}
    with open(deb) as handle:
        for line in handle:
            key, sep, value = line.partition(":")
            if sep:
                fields[key.strip()] = value.strip()
    return fields


def install_deb(deb):
    fields = control(deb)
    db = database()
    db[fields["Package"]] = {"version": fields["Version"], "files": fields["Files"].split()}
    with open(DB, "w") as handle:
        json.dump(db, handle)
    log(installed=fields["Package"], version=fields["Version"])


def version_key(text):
    if text in ("", "<unknown>"):
        return None
    if not re.fullmatch(r"\d+(\.\d+)*", text):
        sys.stderr.write("dpkg: error: version '%s' has bad syntax: invalid character in version number\n" % text)
        sys.exit(2)
    return tuple(int(part) for part in text.split("."))


def compare_versions(left, op, right):
    a, b = version_key(left), version_key(right)
    blank_high = op.endswith("-nl")
    op = op[:-3] if blank_high else op
    if a == b:
        result = 0
    elif a is None:
        result = 1 if blank_high else -1
    elif b is None:
        result = -1 if blank_high else 1
    else:
        result = (a > b) - (a < b)
    checks = {"lt": result < 0, "<<": result < 0, "le": result <= 0, "<=": result <= 0, "eq": result == 0,
              "=": result == 0, "ne": result != 0, "ge": result >= 0, ">=": result >= 0, "gt": result > 0,
              ">>": result > 0}
    sys.exit(0 if checks[op] else 1)


def show(package, fmt):
    entry = database().get(package)
    if entry is None:
        sys.stderr.write("dpkg-query: no packages found matching %s\n" % package)
        sys.exit(1)
    values = {"Package": package, "Version": entry["version"], "Status": "install ok installed",
              "db:Status-Abbrev": "ii ", "db:Status-Status": "installed", "Architecture": "amd64"}
    text = re.sub(r"\$\{([^}]+)\}", lambda m: values.get(m.group(1), ""), fmt)
    sys.stdout.write(text.replace("\\n", "\n").replace("\\t", "\t"))


def files(package):
    entry = database().get(package)
    if entry is None:
        sys.stderr.write("dpkg-query: package '%s' is not installed\n" % package)
        sys.exit(1)
    sys.stdout.write("".join(path + "\n" for path in entry["files"]))


def status(package):
    show(package, "Package: ${Package}\nStatus: ${Status}\nVersion: ${Version}\n")


log()
if NAME == "curl":
    output, url, index = None, None, 0
    valued = {"--proto", "--proto-redir", "--retry", "--max-time", "-m", "--connect-timeout", "-H", "--header",
              "-A", "--user-agent", "--retry-delay", "--retry-max-time", "-w", "--write-out", "-X", "--request",
              "-e", "--referer", "--cacert", "--capath", "-u", "--user", "--tlsv1.2-max"}
    while index < len(ARGS):
        word = ARGS[index]
        if word in ("-o", "--output"):
            output = ARGS[index + 1]
            index += 2
            continue
        if word.startswith("--output="):
            output = word.split("=", 1)[1]
        elif word in valued:
            index += 2
            continue
        elif word.startswith("http://") or word.startswith("https://"):
            url = word
        index += 1
    with open(os.path.join(STATE, "urls.json")) as handle:
        served = json.load(handle)
    if url not in served:
        sys.stderr.write("curl: (22) The requested URL returned error: 404\n")
        sys.exit(22)
    with open(served[url], "rb") as handle:
        body = handle.read()
    if output:
        with open(output, "wb") as handle:
            handle.write(body)
    else:
        sys.stdout.buffer.write(body)
elif NAME in ("apt-get", "apt"):
    if ARGS and ARGS[0] in ("install", "reinstall"):
        for word in ARGS[1:]:
            if word.endswith(".deb") and os.path.isfile(word):
                install_deb(word)
elif NAME == "dpkg":
    if ARGS[:1] == ["--compare-versions"]:
        compare_versions(*ARGS[1:4])
    elif ARGS[:1] in (["-L"], ["--listfiles"]):
        files(ARGS[1])
    elif ARGS[:1] in (["-s"], ["--status"]):
        status(ARGS[1])
    elif ARGS[:1] in (["-i"], ["--install"]):
        install_deb(ARGS[-1])
    elif ARGS[:1] == ["--print-architecture"]:
        print("amd64")
elif NAME == "dpkg-query":
    fmt, packages, index = "${Package}\t${Version}\n", [], 0
    mode = None
    while index < len(ARGS):
        word = ARGS[index]
        if word in ("-f", "--showformat"):
            fmt = ARGS[index + 1]
            index += 2
            continue
        if word.startswith("--showformat=") or word.startswith("-f="):
            fmt = word.split("=", 1)[1]
        elif word in ("-W", "--show", "-s", "--status", "-L", "--listfiles", "-l", "--list"):
            mode = word
        elif not word.startswith("-"):
            packages.append(word)
        index += 1
    for package in packages:
        if mode in ("-L", "--listfiles"):
            files(package)
        elif mode in ("-s", "--status"):
            status(package)
        else:
            show(package, fmt)
elif NAME == "dpkg-deb":
    deb = next((word for word in ARGS if word.endswith(".deb")), None)
    fields = control(deb)
    if ARGS[:1] in (["-f"], ["--field"]):
        wanted = ARGS[2:]
        if len(wanted) == 1:
            print(fields.get(wanted[0], ""))
        else:
            for key in wanted or fields:
                print("%s: %s" % (key, fields.get(key, "")))
    elif ARGS[:1] in (["-W"], ["--show"]):
        print("%s\t%s" % (fields["Package"], fields["Version"]))
    else:
        for key, value in fields.items():
            print("%s: %s" % (key, value))
elif NAME == "systemctl":
    if ARGS[:1] == ["is-active"]:
        print("active")
sys.exit(0)
'''


class Droplet:
    """A scratch copy of the parts of the droplet the root updater touches."""

    def __init__(self, scratch):
        self.root = Path(scratch).resolve()
        assert not re.search(r"\s", str(self.root)), "the scratch folder must not contain spaces"
        self.account = server_account()
        self.account_folders = [self.machine(path) for path in server_account_folders(self.account)]
        self.stubs = self.root / "_stubs"
        self.state = self.root / "_stub-state"
        self.victim = self.machine("/etc/sudoers.d/zz-planted-by-the-server-account")
        for folder in (
            self.stubs, self.state, self.state / "release", self.machine("/etc/swarm-demo"), self.machine("/run"),
            self.machine("/tmp"), self.machine("/root"), self.victim.parent, *self.account_folders,
        ):  # fmt: skip
            folder.mkdir(parents=True, exist_ok=True)
        pubkey = json.loads((REPO / "apps" / "server" / "tauri.conf.json").read_text())["plugins"]["updater"]["pubkey"]
        self.machine("/etc/swarm-demo/updater.pub").write_bytes(base64.b64decode(pubkey))
        interpreter = sys.executable if not re.search(r"\s", sys.executable) else "/usr/bin/env python3"
        for name in STUBBED:
            stub = self.stubs / name
            stub.write_text(f"#!{interpreter}\n{STUB_SOURCE}")
            stub.chmod(0o755)
        self.script = self.root / "_updater" / "swarm-demo-install"
        self.script.parent.mkdir()
        self.script.write_text(self.sandboxed(INSTALLER.read_text()))
        self.script.chmod(0o755)
        self.environment = dict(updater_environment())
        self.repo = self.environment.get("SWARM_DEMO_RELEASE_REPO", "SWARM-Media-Steaming/swarm")
        self.served = {}

    def machine(self, path):
        return self.root / path.lstrip("/")

    def sandboxed(self, text):
        roots = "|".join(re.escape(root) for root in MACHINE_ROOTS)
        text = re.sub(rf"(?<![\w.:/~$-])/({roots})/", lambda m: f"{self.root}/{m.group(1)}/", text)
        names = "|".join(re.escape(name) for name in STUBBED)
        return re.sub(rf"(?<![\w./-])(?:/usr)?/s?bin/({names})(?![\w.-])", lambda m: f"{self.stubs}/{m.group(1)}", text)

    def publish(self, version):
        """Makes `version` the latest stable release on the fake GitHub."""
        name = f"SWARM.Server_{version}_amd64.deb"
        deb = self.state / "release" / name
        deb.write_text(
            f"Package: {PACKAGE}\nVersion: {version}\nArchitecture: amd64\n"
            f"Files: {PROGRAM} /usr/share/applications/{PACKAGE}.desktop\n"
        )
        url = f"https://github.com/{self.repo}/releases/download/server-v{version}/{name}"
        signature = base64.b64encode(
            f"untrusted comment: signature from tauri secret key\nRUQAAAA=\ntrusted comment: file:{name}\nAAAA\n".encode()
        ).decode()
        manifest = self.state / "release" / f"latest-{version}.json"
        manifest.write_text(json.dumps({
            "version": version, "notes": "", "pub_date": "2026-01-01T00:00:00Z",
            "platforms": {"linux-x86_64-deb": {"signature": signature, "url": url}},
        }))  # fmt: skip
        self.served[f"https://github.com/{self.repo}/releases/latest/download/latest.json"] = str(manifest)
        self.served[url] = str(deb)
        (self.state / "urls.json").write_text(json.dumps(self.served))

    def run_updater(self):
        environment = {
            "PATH": f"{self.stubs}:/usr/bin:/bin:/usr/sbin:/sbin",
            "HOME": str(self.machine("/root")),
            "TMPDIR": str(self.machine("/tmp")),
            "LANG": "C",
            "LC_ALL": "C",
            "PYTHONDONTWRITEBYTECODE": "1",
            "DEMO_TEST_STUB_STATE": str(self.state),
            **self.environment,
        }
        return subprocess.run(
            ["bash", str(self.script)], cwd=str(self.root), env=environment,
            capture_output=True, text=True, timeout=120,
        )  # fmt: skip

    def installed_versions(self):
        calls = self.state / "calls.jsonl"
        if not calls.exists():
            return []
        return [entry["version"] for entry in map(json.loads, calls.read_text().splitlines()) if "installed" in entry]

    def account_files(self):
        """Every file and link under a folder the server's account owns."""
        found = {}
        for folder in self.account_folders:
            for parent, directories, names in os.walk(folder, followlinks=False):
                for name in names + [d for d in directories if os.path.islink(os.path.join(parent, d))]:
                    path = Path(parent, name)
                    found[path] = ("link", os.readlink(path)) if path.is_symlink() else ("file", path.read_bytes())
        return found

    def kept_by_updater(self, before):
        after = self.account_files()
        return sorted(path for path, value in after.items() if before.get(path) != value)


def describe(result):
    return f"exit {result.returncode}\nstdout:\n{result.stdout}\nstderr:\n{result.stderr}"


class RootUpdaterTrustsNothingTheServerAccountControls(unittest.TestCase):
    def setUp(self):
        if shutil.which("bash") is None:
            self.skipTest("bash is not installed")
        scratch = tempfile.mkdtemp(prefix="swarm-demo-updater-")
        self.addCleanup(shutil.rmtree, scratch, ignore_errors=True)
        self.droplet = Droplet(scratch)
        # The server's account must own at least its library, so an empty list
        # means bootstrap.sh could not be read, not that nothing is exposed.
        self.assertTrue(
            self.droplet.account_folders,
            f"could not read which folders bootstrap.sh gives the {self.droplet.account!r} account",
        )
        # A normal first install, so the updater records whatever it keeps.
        self.droplet.publish("0.2.0")
        before = self.droplet.account_files()
        first = self.droplet.run_updater()
        self.assertEqual(self.droplet.installed_versions(), ["0.2.0"], "the first install did not run\n" + describe(first))
        self.kept = self.droplet.kept_by_updater(before)

    def test_a_version_written_by_the_server_account_cannot_stop_stable_updates(self):
        for path in self.kept:
            path.unlink()
            path.write_text("999.0.0\n")
        self.droplet.publish("0.3.0")

        result = self.droplet.run_updater()

        self.assertIn(
            "0.3.0",
            self.droplet.installed_versions(),
            "the root updater skipped the new stable release 0.3.0 because the server's own account wrote "
            f"999.0.0 into {[str(p.relative_to(self.droplet.root)) for p in self.kept]}, a file in a folder that "
            "account owns. A compromised demo server could stop every future update this way.\n" + describe(result),
        )

    def test_the_root_updater_never_writes_through_a_link_the_server_account_planted(self):
        for path in self.kept:
            path.unlink()
            os.symlink(self.droplet.victim, path)
        self.droplet.publish("0.3.0")

        result = self.droplet.run_updater()

        self.assertFalse(
            self.droplet.victim.exists() or self.droplet.victim.is_symlink(),
            "the root updater followed a symlink the server's own account placed at "
            f"{[str(p.relative_to(self.droplet.root)) for p in self.kept]} and created "
            f"{self.droplet.victim.relative_to(self.droplet.root)} as root "
            f"(contents {self.droplet.victim.read_text()!r}). "
            "A compromised demo server could create any file on the droplet this way.\n" + describe(result)
            if self.droplet.victim.exists()
            else "",
        )
        self.assertIn("0.3.0", self.droplet.installed_versions(), "the update itself must still happen\n" + describe(result))


if __name__ == "__main__":
    unittest.main()
