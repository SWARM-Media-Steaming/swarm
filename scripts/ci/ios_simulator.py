"""Keep the loopback-only test peer alive for the simulator test run."""
import json
import subprocess



def make_video(path):
    import imageio_ffmpeg

    subprocess.run([
        imageio_ffmpeg.get_ffmpeg_exe(), "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", "testsrc2=size=320x180:rate=24:duration=5", "-c:v", "libx264",
        "-pix_fmt", "yuv420p", "-movflags", "+faststart", path,
    ], check=True)


def main():
    devices = json.loads(subprocess.check_output(["xcrun", "simctl", "list", "devices", "available", "--json"]))
    phones = [
        device["udid"]
        for runtime, available in devices["devices"].items()
        if ".iOS-" in runtime
        for device in available
        if device["name"].startswith("iPhone")
    ]
    if not phones:
        raise SystemExit("Install an iOS simulator runtime in Xcode.")
    make_video("target/test.mp4")
    with subprocess.Popen(
        ["target/debug/examples/test_peer", "--video", "target/test.mp4"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    ) as peer:
        try:
            if peer.stdout.readline().strip() != "ready":
                raise SystemExit("The simulator test server could not start.")
            subprocess.run([
                "scripts/build_ios_app.sh", "-destination", f"platform=iOS Simulator,id={phones[-1]}",
                "CODE_SIGNING_ALLOWED=NO", "-parallel-testing-enabled", "NO", "test",
            ], check=True)
        finally:
            peer.stdin.close()
            peer.wait(timeout=10)


if __name__ == "__main__":
    main()
