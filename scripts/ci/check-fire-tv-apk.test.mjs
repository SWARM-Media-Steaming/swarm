import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const script = fileURLToPath(new URL("./check-fire-tv-apk.sh", import.meta.url));

// Stand-ins for the Android tools and unzip, answering as they do for the real
// APK. The lists are longer than a pipe holds, so a check that stops reading at
// the first match would kill the tool and fail.
const tool = `#!/usr/bin/env bash
filler() { for n in {1..3000}; do echo "$1 a line that makes the list as long as a real one"; done; }
case "$(basename "$0") $1 $2" in
  "apksigner verify --print-certs") echo "Signer #1 certificate DN: CN=\${SIGNER:-SWARM}" ;;
  "aapt dump badging") echo "package: name='app.swarm.tv'"
    echo "native-code: \${ABIS-'arm64-v8a' 'armeabi-v7a' 'x86'}"
    [ -z "\${DEBUGGABLE:-}" ] || echo application-debuggable ;;
  "aapt dump permissions") [ -z "\${PERMISSION:-}" ] || echo "uses-permission: name='$PERMISSION'"
    filler uses-permission ;;
  "unzip -l "*) for name in \${CREDITS-open-source demo-credits}; do echo "9 assets/credits/$name.txt"; done
    filler 9 ;;
esac
`;

test("a release APK is accepted, and one Amazon could flag is refused", () => {
  const sdk = mkdtempSync(join(tmpdir(), "fire-tv-apk-"));
  try {
    const tools = join(sdk, "build-tools", "35.0.0");
    mkdirSync(tools, { recursive: true });
    for (const name of ["zipalign", "apksigner", "aapt", "unzip"]) {
      writeFileSync(join(tools, name), tool, { mode: 0o755 });
    }
    const cases = [
      ["good", {}, null],
      ["foreground service", { PERMISSION: "android.permission.FOREGROUND_SERVICE" }, /FOREGROUND_SERVICE/],
      ["debug signature", { SIGNER: "Android Debug" }, /debug-signed/],
      ["debuggable", { DEBUGGABLE: "1" }, /debuggable/],
      ["no 32-bit support", { ABIS: "'arm64-v8a'" }, /every Fire TV/],
      ["no open-source credits", { CREDITS: "demo-credits" }, /open-source/],
      ["no demo credits", { CREDITS: "open-source" }, /demo-credits/],
    ];
    for (const [label, env, refusal] of cases) {
      const { status, stderr } = spawnSync("bash", [script, "app.apk"], {
        encoding: "utf8",
        env: { ...process.env, ANDROID_HOME: sdk, PATH: `${tools}:${process.env.PATH}`, ...env },
      });
      assert.equal(status, refusal ? 1 : 0, `${label}: ${stderr}`);
      if (refusal) assert.match(stderr, refusal, label);
    }
  } finally {
    rmSync(sdk, { recursive: true, force: true });
  }
});
