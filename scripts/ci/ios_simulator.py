"""Keep the loopback-only test peer alive for the simulator test run."""
import fcntl
import json
import subprocess

# The app has the test server's port built in, and simulators belong to the whole
# machine, so only one checkout can use them at a time.
LOCK = "/tmp/swarm-ios-simulator.lock"


def exclusive(path=LOCK):
    """Waits for any other run to finish. Closing the returned file lets the next one in."""
    lock = open(path, "a")
    fcntl.flock(lock, fcntl.LOCK_EX)
    return lock


def make_video(path):
    import imageio_ffmpeg

    subprocess.run([
        imageio_ffmpeg.get_ffmpeg_exe(), "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", "testsrc2=size=320x180:rate=24:duration=300", "-c:v", "libx264",
        "-pix_fmt", "yuv420p", "-movflags", "+faststart", path,
    ], check=True)


def main():
    with exclusive():
        run_on_new_phone()


def run_on_new_phone():
    devices = json.loads(subprocess.check_output(["xcrun", "simctl", "list", "devices", "available", "--json"]))
    phones = [
        (device["deviceTypeIdentifier"], runtime)
        for runtime, available in devices["devices"].items()
        if ".iOS-" in runtime
        for device in available
        if device["name"].startswith("iPhone")
    ]
    if not phones:
        raise SystemExit("Install an iOS simulator runtime in Xcode.")
    make_video("target/test.mp4")
    # Its own iPhone, so the app is a new installation every time.
    phone = subprocess.check_output(["xcrun", "simctl", "create", "SWARM test", *phones[-1]], text=True).strip()
    try:
        run_tests(phone)
    finally:
        subprocess.run(["xcrun", "simctl", "delete", phone], check=True)


def run_tests(phone):
    with subprocess.Popen(
        ["target/debug/examples/test_peer", "--video", "target/test.mp4"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    ) as peer:
        try:
            if peer.stdout.readline().strip() != "ready":
                raise SystemExit("The simulator test server could not start.")
            subprocess.run([
                "scripts/build_ios_app.sh", "-destination", f"platform=iOS Simulator,id={phone}",
                "CODE_SIGN_IDENTITY=-", "-parallel-testing-enabled", "NO", "test",
            ], check=True)
        finally:
            peer.stdin.close()
            peer.wait(timeout=10)


if __name__ == "__main__":
    main()
