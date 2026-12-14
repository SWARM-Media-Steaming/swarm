"""Issue #614 security regression: the demo droplet's root updater must not be
stopped by a lock that the internet-facing server's own account can take
(CWE-412, unrestricted externally accessible lock).

The requirement it protects (issue #614, "Install and updates (cloud-init)"):
"Its built-in auto-update is set to the **stable** channel so the demo server
never falls behind the TV app."

On the demo droplet SWARM Server runs as an unprivileged account
(swarm-demo-server.service, `User=swarm`) and answers the whole internet on
UDP 443. The daily root updater (deploy/demo/droplet/install_server.sh, started
by swarm-demo-update.service) guards itself with a lock file. When that lock is
already taken it prints "another install is running" and exits 0. systemd
starts the updater with the default umask (0022, the unit sets no UMask=), so
the lock is created readable by every account, in a folder every account can
search. flock(2) needs only a read-only descriptor, so whoever runs code as the
server's account can open the file and hold the lock for as long as it likes:
every later run then skips the newer stable release, and still reports success.

How the test works, with no network, no root and nothing installed:
the real install_server.sh runs under bash with the umask its systemd unit
gives it. Machine paths under /etc, /var, /run (and a few other system roots)
are moved into a scratch folder whose system folders have the modes they have
on Ubuntu. curl, minisign, apt-get, dpkg, dpkg-deb, systemctl and chown are
local stand-ins that serve a fake stable release and record what was
installed; flock is a working stand-in built on flock(2). After a normal first
install, the test takes an exclusive lock, through a read-only descriptor, on
every file or folder the updater created that the server's account could open:
it must be able to search every folder on the way (others +x) and read the file
itself (others +r), and the path must not be hidden from the server's unit
(InaccessiblePaths=, TemporaryFileSystem=, PrivateTmp=, ProtectHome=). It then
publishes a newer stable release and runs the updater again. The newer release
must be installed.

Run: python3 -B tests/adversarial/security/issue_614_demo/test_update_lock_outside_server_account.py
Needs python3 and bash.
"""
import base64
import fcntl
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True

REPO = Path(__file__).resolve().parents[4]
INSTALLER = REPO / "deploy" / "demo" / "droplet" / "install_server.sh"
TERRAFORM = REPO / "deploy" / "terraform" / "digitalocean"
TEMPLATE = TERRAFORM / "demo-cloud-init.yaml.tftpl"
TAURI_CONF = REPO / "apps" / "server" / "tauri.conf.json"
PACKAGE = "swarm-server"
# Only checked to be executable by the updater; it is never run.
PROGRAM = "/usr/bin/true"
STUBBED = ("curl", "minisign", "apt-get", "apt", "dpkg", "dpkg-deb", "dpkg-query", "systemctl", "chown", "flock")
MACHINE_ROOTS = ("etc", "var", "run", "opt", "srv", "home", "root", "tmp", "mnt", "boot", "usr/local", "dev/shm")
# Folders that exist on a stock Ubuntu droplet before the updater first runs,
# with their real modes. /etc/swarm-demo is written by cloud-init as root.
SYSTEM_FOLDERS = {
    "/etc": 0o755, "/etc/swarm-demo": 0o755, "/var": 0o755, "/var/lib": 0o755, "/var/cache": 0o755,
    "/var/log": 0o755, "/var/tmp": 0o1777, "/run": 0o755, "/run/lock": 0o1777, "/tmp": 0o1777,
    "/root": 0o700, "/opt": 0o755, "/srv": 0o755, "/home": 0o755, "/mnt": 0o755, "/boot": 0o755,
    "/usr/local": 0o755, "/usr/local/sbin": 0o755, "/usr/local/lib": 0o755, "/dev/shm": 0o1777,
}  # fmt: skip
# Where systemd creates a unit's own folders, and their default mode.
UNIT_FOLDERS = {
    "RuntimeDirectory": ("/run", "RuntimeDirectoryMode"),
    "StateDirectory": ("/var/lib", "StateDirectoryMode"),
    "CacheDirectory": ("/var/cache", "CacheDirectoryMode"),
    "LogsDirectory": ("/var/log", "LogsDirectoryMode"),
    "ConfigurationDirectory": ("/etc", "ConfigurationDirectoryMode"),
}
TRUE = ("1", "yes", "true", "on")


# ---------------------------------------------------------------------------
# What the repository says


def unit_settings(unit):
    text = TEMPLATE.read_text()
    match = re.search(rf"path: /etc/systemd/system/{re.escape(unit)}\n(.*?)(?=\n  - path:|\n\S)", text, re.S)
    assert match, f"{unit} is not in {TEMPLATE.name}"
    settings = {}
    for line in match.group(1).splitlines():
        line = line.strip()
        if not line or line.startswith(("#", ";", "[", "content:", "permissions:")) or "=" not in line:
            continue
        key, _, value = line.partition("=")
        settings.setdefault(key.strip(), []).append(value.strip())
    return settings


def terraform_defaults():
    demo_tf = (TERRAFORM / "demo.tf").read_text()
    return dict(re.findall(r'variable\s+"demo_(\w+)"\s*\{[^}]*?default\s*=\s*"([^"]*)"', demo_tf, re.S))


def updater_environment(settings):
    """The update unit's Environment= lines, rendered with demo.tf's defaults."""
    defaults = terraform_defaults()
    environment = {}
    for value in settings.get("Environment", []):
        for key, item in re.findall(r'"?([A-Za-z_]\w*)=([^"\s]*)"?', value):
            environment[key] = re.sub(r"\$\{(\w+)\}", lambda m: defaults.get(m.group(1), m.group(0)), item)
    return environment


def hidden_from_the_server_unit(settings):
    """Machine paths the server's own unit cannot see at all."""
    hidden = []
    for key in ("InaccessiblePaths", "TemporaryFileSystem"):
        for value in settings.get(key, []):
            for word in value.split():
                word = word.lstrip("-+").split(":", 1)[0]
                if word.startswith("/"):
                    hidden.append(word.rstrip("/") or "/")
    if settings.get("PrivateTmp", ["no"])[-1].lower() in TRUE:
        hidden += ["/tmp", "/var/tmp"]
    if settings.get("ProtectHome", ["no"])[-1].lower() in TRUE + ("tmpfs",):
        hidden += ["/home", "/root", "/run/user"]
    return hidden


# ---------------------------------------------------------------------------
# Local stand-ins for the commands the updater runs as root

STUB_SOURCE = r'''
import errno, fcntl, json, os, re, subprocess, sys, time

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
        sys.stderr.write("dpkg: error: version '%s' has bad syntax\n" % text)
        sys.exit(2)
    return tuple(int(part) for part in text.split("."))


def compare_versions(left, op, right):
    a, b = version_key(left), version_key(right)
    if a == b:
        result = 0
    elif a is None:
        result = -1
    elif b is None:
        result = 1
    else:
        result = (a > b) - (a < b)
    checks = {"lt": result < 0, "<<": result < 0, "le": result <= 0, "<=": result <= 0, "eq": result == 0,
              "=": result == 0, "ne": result != 0, "ge": result >= 0, ">=": result >= 0, "gt": result > 0,
              ">>": result > 0}
    sys.exit(0 if checks[op] else 1)


def files(package):
    entry = database().get(package)
    if entry is None:
        sys.stderr.write("dpkg-query: package '%s' is not installed\n" % package)
        sys.exit(1)
    sys.stdout.write("".join(path + "\n" for path in entry["files"]))


def opened_path(fd):
    """The file behind a descriptor, for the test's failure message."""
    try:
        return os.readlink("/proc/self/fd/%d" % fd)
    except OSError:
        pass
    try:
        return fcntl.fcntl(fd, fcntl.F_GETPATH, bytes(1024)).split(b"\0", 1)[0].decode()
    except (AttributeError, OSError, ValueError):
        return None


def flock():
    """util-linux flock(1) on top of flock(2): `flock [-n|-w secs] [-s|-x] FD`,
    `flock [...] FILE COMMAND...` and `flock [...] FILE -c COMMAND`."""
    mode, nonblock, wait, conflict, command, unlock = fcntl.LOCK_EX, False, None, 1, None, False
    rest, target = list(ARGS), None
    while rest:
        word = rest.pop(0)
        if word in ("-n", "--nb", "--nonblock"):
            nonblock = True
        elif word in ("-s", "--shared"):
            mode = fcntl.LOCK_SH
        elif word in ("-x", "-e", "--exclusive"):
            mode = fcntl.LOCK_EX
        elif word in ("-u", "--unlock"):
            unlock = True
        elif word in ("-w", "--wait", "--timeout"):
            wait = float(rest.pop(0))
        elif word.startswith(("--wait=", "--timeout=")):
            wait = float(word.split("=", 1)[1])
        elif word in ("-E", "--conflict-exit-code"):
            conflict = int(rest.pop(0))
        elif word in ("-c", "--command"):
            command = ["/bin/sh", "-c", rest.pop(0)]
        elif word in ("-o", "--close", "-F", "--no-fork", "--verbose", "--"):
            continue
        elif target is None:
            target = word
            if not re.fullmatch(r"\d+", word) and rest and rest[0] not in ("-c", "--command"):
                command, rest = rest, []
    if re.fullmatch(r"\d+", target):
        fd = int(target)
    elif os.path.isdir(target):
        fd = os.open(target, os.O_RDONLY)
    else:
        fd = os.open(target, os.O_RDONLY | os.O_CREAT | os.O_NOCTTY, 0o666)
    if unlock:
        fcntl.flock(fd, fcntl.LOCK_UN)
        sys.exit(0)
    deadline = None if wait is None else time.monotonic() + wait
    while True:
        try:
            fcntl.flock(fd, mode | fcntl.LOCK_NB)
            break
        except OSError as error:
            if error.errno not in (errno.EAGAIN, errno.EWOULDBLOCK, errno.EACCES):
                raise
            if nonblock or (deadline is not None and time.monotonic() >= deadline):
                log(lock="refused", target=target, path=opened_path(fd))
                sys.exit(conflict)
            time.sleep(0.05)
    log(lock="taken", target=target)
    if command:
        sys.exit(subprocess.call(command))
    sys.exit(0)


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
    elif ARGS[:1] in (["-i"], ["--install"]):
        install_deb(ARGS[-1])
    elif ARGS[:1] == ["--print-architecture"]:
        print("amd64")
elif NAME == "dpkg-query":
    packages = [word for word in ARGS if not word.startswith("-")]
    if any(word in ("-L", "--listfiles") for word in ARGS):
        for package in packages:
            files(package)
    else:
        for package in packages:
            entry = database().get(package)
            if entry is None:
                sys.exit(1)
            print("%s\t%s" % (package, entry["version"]))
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
    else:
        for key, value in fields.items():
            print("%s: %s" % (key, value))
elif NAME == "flock":
    flock()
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
        server = unit_settings("swarm-demo-server.service")
        self.account = (server.get("User") or ["root"])[-1]
        self.hidden = hidden_from_the_server_unit(server)
        update = unit_settings("swarm-demo-update.service")
        self.umask = int((update.get("UMask") or ["0022"])[-1], 8)
        self.environment = updater_environment(update)
        self.repo = self.environment.get("SWARM_DEMO_RELEASE_REPO", "SWARM-Media-Steaming/swarm")
        self.stubs = self.root / "_stubs"
        self.state = self.root / "_stub-state"
        self.private = (self.stubs, self.state, self.root / "_updater")
        for folder in (self.stubs, self.state / "release", self.root / "_updater"):
            folder.mkdir(parents=True)
        for path, mode in sorted(SYSTEM_FOLDERS.items()):
            self.make_folder(path, mode)
        # Folders systemd itself creates for the update unit before it starts.
        for key, (base, mode_key) in UNIT_FOLDERS.items():
            mode = int((update.get(mode_key) or ["0755"])[-1], 8)
            for value in update.get(key, []):
                for name in value.split():
                    self.make_folder(f"{base}/{name.split(':', 1)[0]}", mode)
        pubkey = json.loads(TAURI_CONF.read_text())["plugins"]["updater"]["pubkey"]
        self.machine("/etc/swarm-demo/updater.pub").write_bytes(base64.b64decode(pubkey))
        interpreter = sys.executable if not re.search(r"\s", sys.executable) else "/usr/bin/env python3"
        for name in STUBBED:
            stub = self.stubs / name
            stub.write_text(f"#!{interpreter}\n{STUB_SOURCE}")
            stub.chmod(0o755)
        self.script = self.root / "_updater" / "swarm-demo-install"
        self.script.write_text(self.sandboxed(INSTALLER.read_text()))
        self.script.chmod(0o755)
        self.served = {}

    def machine(self, path):
        return self.root / path.lstrip("/")

    def make_folder(self, path, mode):
        folder = self.machine(path)
        folder.mkdir(parents=True, exist_ok=True)
        os.chmod(folder, mode)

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

    def run_updater(self, timeout=60):
        """Runs the updater with its unit's umask. Returns (exit code or None if it hung, output)."""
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
        process = subprocess.Popen(
            ["/bin/sh", "-c", 'umask "$0" && exec bash "$1"', f"{self.umask:04o}", str(self.script)],
            cwd=str(self.root), env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            start_new_session=True,
        )  # fmt: skip
        try:
            output, _ = process.communicate(timeout=timeout)
            return process.returncode, output
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            output, _ = process.communicate()
            return None, output

    def calls(self):
        calls = self.state / "calls.jsonl"
        return list(map(json.loads, calls.read_text().splitlines())) if calls.exists() else []

    def installed_versions(self):
        return [entry["version"] for entry in self.calls() if "installed" in entry]

    def refused_locks(self):
        """Machine paths of the locks the updater's own flock was refused on."""
        refused = []
        for entry in self.calls():
            if entry.get("lock") == "refused":
                path = Path(entry.get("path") or entry["target"])
                try:
                    refused.append("/" + path.resolve().relative_to(self.root).as_posix())
                except ValueError:
                    refused.append(str(entry.get("path") or entry["target"]))
        return refused

    def machine_paths(self):
        found = set()
        for parent, directories, names in os.walk(self.root, followlinks=False):
            directories[:] = [d for d in directories if Path(parent, d) not in self.private]
            found.update(Path(parent, name) for name in directories + names)
        return found

    def server_account_can_open(self, path):
        """Whether an account that is neither root nor in root's group, running
        inside the server's unit, could open `path` read-only."""
        machine = "/" + path.relative_to(self.root).as_posix()
        if any(machine == hidden or machine.startswith(hidden.rstrip("/") + "/") for hidden in self.hidden):
            return False
        folder = self.root
        for part in path.relative_to(self.root).parts[:-1]:
            folder = folder / part
            mode = os.lstat(folder).st_mode
            if stat.S_ISLNK(mode) or not mode & stat.S_IXOTH:
                return False
        mode = os.lstat(path).st_mode
        return not stat.S_ISLNK(mode) and bool(mode & stat.S_IROTH)


class RootUpdaterCannotBeStoppedByTheServerAccount(unittest.TestCase):
    def setUp(self):
        if shutil.which("bash") is None:
            self.skipTest("bash is not installed")
        scratch = tempfile.mkdtemp(prefix="swarm-demo-update-lock-")
        self.addCleanup(shutil.rmtree, scratch, ignore_errors=True)
        self.droplet = Droplet(scratch)
        if self.droplet.account in ("root", "0"):
            self.skipTest("the server runs as root, so there is no separate account to model")
        self.droplet.publish("0.2.0")
        before = self.droplet.machine_paths()
        code, output = self.droplet.run_updater()
        self.assertEqual(
            self.droplet.installed_versions(), ["0.2.0"], f"the first install did not run (exit {code}):\n{output}"
        )
        self.created = sorted(self.droplet.machine_paths() - before)

    def hold_locks_as_the_server_account(self):
        held = []
        for path in self.created:
            if not self.droplet.server_account_can_open(path):
                continue
            try:
                descriptor = os.open(path, os.O_RDONLY)
            except OSError:
                continue
            self.addCleanup(os.close, descriptor)
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except OSError:
                continue
            mode = stat.S_IMODE(os.lstat(path).st_mode)
            held.append(f"/{path.relative_to(self.droplet.root).as_posix()} (mode {mode:04o})")
        return held

    def test_a_lock_held_by_the_server_account_cannot_stop_stable_updates(self):
        held = self.hold_locks_as_the_server_account()
        self.droplet.publish("0.3.0")

        code, output = self.droplet.run_updater()

        outcome = "hung waiting for the lock" if code is None else f"exited {code}"
        refused = self.droplet.refused_locks()
        self.assertIn(
            "0.3.0",
            self.droplet.installed_versions(),
            f"the root updater never installed the new stable release 0.3.0 while the server's own account "
            f"({self.droplet.account!r}) held a lock, through a read-only descriptor, on files the updater created "
            f"where that account can open them: {held}. The updater's own lock was refused on {refused or 'nothing'}, "
            f"and the updater {outcome}. A compromised demo server could stop every future stable update this way, "
            f"so the demo server falls behind the TV app.\nUpdater output:\n{output}",
        )


if __name__ == "__main__":
    unittest.main()
