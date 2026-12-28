#!/usr/bin/env python3
"""Makes the signed .pkg file that Roku's store takes, on a real Roku.

    python3 scripts/package_roku.py 192.168.0.186 SWARM_0.4.60_roku.zip

The second argument is the Roku file of a release. It is installed on the Roku,
signed there and saved to clients/tv-roku/out/. Developer Mode must be on.

Asks for the Developer Mode password. A Roku without a signing key gets one, and
its password is saved in the Mac's Keychain as "SWARM Roku signing key" and used
from there next time. SWARM must always be signed with that same key, or an update
loses every viewer's connection.

--new-key at the end replaces a key whose password is lost. That is harmless only
while SWARM has never been published with it.
"""
import getpass
import html
import pathlib
import re
import socket
import subprocess
import sys
import time
import urllib.request
import zipfile

KEYCHAIN_ITEM = "SWARM Roku signing key"
KEYCHAIN = []  # The one to use instead of the default.
OUT = pathlib.Path(__file__).resolve().parent.parent / "clients/tv-roku/out"
WEB, INFO, CONSOLE = 80, 8060, 8080


def stop(message):
    sys.exit(f"\n{message}")


def device_info(ip):
    try:
        with urllib.request.urlopen(f"http://{ip}:{INFO}/query/device-info", timeout=8) as answer:
            text = answer.read().decode("utf-8", "replace")
    except OSError:
        stop(f"No Roku answers at {ip}. Is the TV on?")
    return {name: html.unescape(value) for name, value in re.findall(r"<([\w-]+)>([^<]*)</", text)}


def ask(ip, password, path, *options, save=None):
    """The passwords go to curl through its input, where no other program can read them."""
    options = [("user", f"rokudev:{password}"), *options]
    config = "".join('{} = "{}"\n'.format(k, v.replace("\\", "\\\\").replace('"', '\\"')) for k, v in options)
    command = ["curl", "-sS", "--digest", "-m", "180", "-w", "\n%{http_code}", "-K", "-"]
    if save:
        command += ["-o", str(save)]
    done = subprocess.run([*command, f"http://{ip}:{WEB}/{path}"], input=config.encode(), capture_output=True)
    if done.returncode:
        stop(f"The Roku stopped answering: {done.stderr.decode('utf-8', 'replace').strip()}")
    text, _, code = done.stdout.decode("utf-8", "replace").rpartition("\n")
    if code == "401":
        stop("The Roku refused the Developer Mode password.")
    if code != "200":
        stop(f"The Roku answered with error {code}.")
    return text


def make_key(ip):
    """Runs Roku's genkey. Returns the signing password and the developer ID."""
    text, asked = "", 0
    try:
        with socket.create_connection((ip, CONSOLE), timeout=10) as console:
            console.settimeout(5)
            until = time.monotonic() + 180
            while time.monotonic() < until:
                # Roku says the first try may not be recognized.
                if asked == 0 or (asked < 4 and re.search(r"not recognized|unknown command", text, re.I)):
                    text = ""
                    asked += 1
                    console.sendall(b"genkey\r\n")
                try:
                    part = console.recv(4096)
                except socket.timeout:
                    continue
                if not part:
                    break
                text += part.decode("utf-8", "replace")
                found = re.search(r"Password:\s*(\S+)\s.*?Dev\s?ID:\s*(\w+)\s", text, re.I | re.S)
                if found:
                    return found.groups()
    except OSError as error:
        stop(f"Could not open the Roku's console: {error}")
    stop("The Roku did not make a signing key. Restart it and try again.")


def saved_password(developer):
    """None when it isn't there, or this computer has no Keychain."""
    try:
        done = subprocess.run(
            ["security", "find-generic-password", "-s", KEYCHAIN_ITEM, "-a", developer, "-w", *KEYCHAIN],
            capture_output=True, text=True,
        )
    except FileNotFoundError:
        return None
    return done.stdout.strip() if done.returncode == 0 else None


def save_password(developer, password):
    """False when it could not be saved. Sent as input, where no other program can read it."""
    words = ["add-generic-password", "-U", "-s", KEYCHAIN_ITEM, "-a", developer, "-w", password, *KEYCHAIN]
    try:
        subprocess.run(["security", "-i"], input=" ".join(f'"{w}"' for w in words) + "\n", capture_output=True, text=True)
    except FileNotFoundError:
        return False
    return saved_password(developer) == password


def new_signing_password(ip):
    print("Making a signing key. This can take a minute...")
    password, developer = make_key(ip)
    developer = device_info(ip).get("keyed-developer-id") or developer
    if save_password(developer, password):
        print(f'Saved its password in your Keychain as "{KEYCHAIN_ITEM}".')
        return password
    print(f"\n  Signing password:  {password}\n  Developer ID:      {developer}\n")
    print("Save both in your password manager now. Every update of SWARM needs them,")
    print("and nobody can get them back for you.\n")
    while getpass.getpass("To check that you saved it, paste that signing password here: ").strip() != password:
        print("That is not the same password. Try again.")
    return password


def main():
    words = [word for word in sys.argv[1:] if word != "--new-key"]
    if len(words) != 2:
        stop(__doc__.strip())
    ip, archive = words[0], pathlib.Path(words[1]).resolve()
    try:
        with zipfile.ZipFile(archive) as file:
            manifest = file.read("manifest").decode()
    except (OSError, KeyError, zipfile.BadZipFile):
        stop(f"{archive} is not a Roku app file.")
    numbers = dict(re.findall(r"^(major|minor|build)_version=(\d+)", manifest, re.M))
    version = ".".join(numbers[part] for part in ("major", "minor", "build"))

    info = device_info(ip)
    print(f"SWARM {version} on {info.get('user-device-name', ip)}")
    developer = info.get("keyed-developer-id")
    signing = saved_password(developer) if developer else None
    if signing and "--new-key" in sys.argv:
        stop("This Roku's signing key and its password are both here, so there is no need for a new one.")
    password = getpass.getpass("Developer Mode password, the one you chose for this Roku: ")
    ask(ip, password, "plugin_install")

    print("Installing...")
    page = ask(ip, password, "plugin_install", ("form-string", "mysubmit=Install"), ("form", f"archive=@{archive}"))
    if not re.search(r"Install Success|Identical to previous version", page, re.I):
        stop("The Roku did not accept the file. Open its developer page to see why.")

    if not developer or "--new-key" in sys.argv:
        signing = new_signing_password(ip)
    elif not signing:
        signing = getpass.getpass(f"Signing password for developer ID {developer}: ").strip()

    print("Signing...")
    page = ask(
        ip, password, "plugin_package",
        ("form-string", "mysubmit=Package"), ("form-string", f"app_name=SWARM/{version}"),
        ("form-string", f"passwd={signing}"), ("form-string", f"pkg_time={int(time.time() * 1000)}"),
    )
    failed = re.search(r"Failed: ([^<\"]*)", page)
    link = re.search(r"""["'](pkgs/+[^"']+\.pkg)["']""", page.replace("\\/", "/"))
    if failed or not link:
        stop(f"The Roku did not sign the file. {failed.group(1).strip() if failed else 'Check the signing password.'}")
    OUT.mkdir(parents=True, exist_ok=True)
    package = OUT / f"SWARM_{version}_roku.pkg"
    ask(ip, password, link.group(1), save=package)
    print(f"\nDone. Ready to upload ({package.stat().st_size // 1024} KB):\n{package}")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        stop("Stopped.")
