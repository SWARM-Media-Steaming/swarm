import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const script = fileURLToPath(new URL("./check-fire-tv-apk.sh", import.meta.url));
const mobileScript = fileURLToPath(new URL("./check-android-apk.sh", import.meta.url));

// Stand-ins for the Android tools and unzip, answering as they do for the real
// APK. The lists are longer than a pipe holds, so a check that stops reading at
// the first match would kill the tool and fail.
const tool = `#!/usr/bin/env bash
filler() { for n in {1..3000}; do echo "$1 a line that makes the list as long as a real one"; done; }
case "$(basename "$0") $1 $2" in
  "apksigner verify --print-certs") echo "Signer #1 certificate DN: CN=\${SIGNER:-SWARM}" ;;
  "aapt dump badging") echo "package: name='\${PACKAGE:-app.swarm.tv}' versionCode='7' versionName='1.2.3' "
    echo "native-code: \${ABIS-'arm64-v8a' 'armeabi-v7a' 'x86'}"
    [ -z "\${DEBUGGABLE:-}" ] || echo application-debuggable ;;
  "aapt dump permissions") [ -z "\${PERMISSION:-}" ] || echo "uses-permission: name='$PERMISSION'"
    filler uses-permission ;;
  "unzip -Z1 "*) for name in \${CREDITS-open-source demo-credits}; do echo "assets/credits/$name.txt"; done
    for path in \${PROFILE-assets/dexopt/baseline.prof assets/dexopt/baseline.profm}; do echo "$path"; done
    filler assets ;;
  "dexdump "*) cat "$DEX_DUMP" ;;
esac
`;

// What dexdump prints for the kwik members SWARM reaches by reflection.
const stream = "tech/kwik/core/stream/StreamInputStreamImpl";
const quicStream = "tech/kwik/core/stream/QuicStreamImpl";
const manager = "tech/kwik/core/stream/StreamManager";
const properties = "tech/kwik/core/impl/ClientConnectionConfig";
const builder = "tech/kwik/core/impl/QuicClientConnectionImpl$BuilderImpl";
const fields = [
  [stream, "waitForNextFrameTimeout", "J", "STATIC"],
  [builder, "connectionProperties", `L${properties};`],
  [stream, "receiveBuffer", "Ltech/kwik/core/stream/ReceiveBuffer;"],
  ...["largestOffsetReceived", "finalSize"].map((name) => [stream, name, "J"]),
  ...["closed", "reset", "aborted"].map((name) => [stream, name, "Z"]),
  [stream, "addMonitor", "Ljava/lang/Object;"],
  [quicStream, "streamManager", `L${manager};`],
  [quicStream, "outputClosed", "Z"],
  [manager, "streams", "Ljava/util/Map;"],
];
const methods = [
  [properties, "setMaxConnectionBufferSize", "(J)V"],
  [properties, "maxConnectionBufferSize", "()J"],
  [manager, "updateConnectionFlowControl", "(I)V"],
  ["tech/kwik/core/stream/ReceiveBuffer", "readOffset", "()J"],
];
const member = ([owner, name, type, access = "PRIVATE"]) =>
  `  Class descriptor  : 'L${owner};'\n      name          : '${name}'\n` +
  `      type          : '${type}'\n      access        : 0x0002 (${access})\n`;
const get = ([owner, name, type]) =>
  `4ea760: 5320 0000 |0000: iget-wide v0, v2, L${owner};.${name}:${type} // field@0000\n`;
// SWARM's own code, asking for each member by name. The class is only spelled out
// for the read timeout; the rest go through a helper with an object's class.
const lookup = ([owner, name, type]) =>
  "406174:            |[406174] app.swarm.tv.core.transport.PeerQuicClientKt.lookUp:()V\n" +
  (name === "waitForNextFrameTimeout"
    ? `4078cc: 1a00 ddad |0008: const-string v0, "${owner.replaceAll("/", ".")}" // string@addd\n` +
      "4078d0: 7110 f484 |000a: invoke-static {v0}, Ljava/lang/Class;.forName:(Ljava/lang/String;)Ljava/lang/Class; // method@84f4\n"
    : "4061a2: 6e10 b285 |000a: invoke-virtual {v7}, Ljava/lang/Object;.getClass:()Ljava/lang/Class; // method@85b2\n") +
  "4078d6: 0c00      |000d: move-result-object v0\n" +
  `4078d8: 1a02 6ab4 |000e: const-string v2, "${name}" // string@b46a\n` +
  (type.startsWith("(")
    ? "4061dc: 7130 e076 |0010: invoke-static {v0, v2, v4}, Lapp/swarm/tv/core/transport/KwikFlowControlKt;.findMethod:"
    : "4078dc: 6e20 fd84 |0010: invoke-virtual {v0, v2}, Ljava/lang/Class;.getDeclaredField:") +
  "(Ljava/lang/String;) // method@84fd\n";
const dex = ({ declared = fields, read = fields, called = methods, lookedUp = [...fields, ...methods] } = {}) =>
  [...declared.map(member), ...called.map(member), ...read.map(get), ...lookedUp.map(lookup)].join("");
const [timeout, connectionWindow, ...rest] = fields;
const others = [connectionWindow, ...rest];

test("a release APK is accepted, and one that is broken or could be flagged is refused", () => {
  const sdk = mkdtempSync(join(tmpdir(), "fire-tv-apk-"));
  try {
    const tools = join(sdk, "build-tools", "35.0.0");
    mkdirSync(tools, { recursive: true });
    for (const name of ["zipalign", "apksigner", "aapt", "unzip", "dexdump"]) {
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
      ["no baseline profile", { PROFILE: "" }, /baseline profile/],
      ["profile only in backup", {
        PROFILE: "assets/backup/assets/dexopt/baseline.prof assets/dexopt/baseline.profm",
      }, /baseline profile/],
      ["metadata only in backup", {
        PROFILE: "assets/dexopt/baseline.prof assets/backup/assets/dexopt/baseline.profm",
      }, /baseline profile/],
      ["unsigned CI build", { SIGNER: "Android Debug" }, null, { args: ["--debug-signed-ok"] }],
      ["kwik field removed", {}, /waitForNextFrameTimeout:J is gone/, { dump: { declared: others } }],
      ["kwik field made final", {}, /is final/, {
        dump: { declared: [[...timeout.slice(0, 3), "STATIC FINAL"], ...others] },
      }],
      ["kwik field no longer read", {}, /waitForNextFrameTimeout:J is never read/, { dump: { read: others } }],
      ["kwik method removed", {}, /updateConnectionFlowControl/, {
        dump: { called: methods.filter(([, name]) => name !== "updateConnectionFlowControl") },
      }],
      // kwik is intact in these, but SWARM asks it for the wrong thing.
      ["read timeout looked up by another name", {}, /waitForNextFrameTimeout is never looked up/, {
        dump: { lookedUp: [connectionWindow, ...others, ...methods] },
      }],
      ["read timeout looked up on another class", {}, /waitForNextFrameTimeout is never looked up/, {
        dump: { lookedUp: [[quicStream, ...timeout.slice(1)], ...others, ...methods] },
      }],
      ["connection window looked up by another name", {}, /connectionProperties is never looked up/, {
        dump: { lookedUp: [timeout, timeout, ...rest, ...methods] },
      }],
      ["lookup this check does not list", {}, /newKwikField is looked up but not listed/, {
        dump: { lookedUp: [...fields, [stream, "newKwikField", "J"], ...methods] },
      }],
    ];
    const dump = join(sdk, "dex.txt");
    for (const [label, env, refusal, { args = [], dump: contents } = {}] of cases) {
      writeFileSync(dump, dex(contents));
      const { status, stderr } = spawnSync("bash", [script, "app.apk", ...args], {
        encoding: "utf8",
        env: { ...process.env, ANDROID_HOME: sdk, DEX_DUMP: dump, PATH: `${tools}:${process.env.PATH}`, ...env },
      });
      assert.equal(status, refusal ? 1 : 0, `${label}: ${stderr}`);
      if (refusal) assert.match(stderr, refusal, label);
    }
  } finally {
    rmSync(sdk, { recursive: true, force: true });
  }
});

// What dexdump prints for the phone app's compiled-in service address.
const buildConfig = (address) =>
  "  Class descriptor  : 'Lapp/swarm/mobile/BuildConfig;'\n" +
  "      name          : 'SWARM_SERVICE_URL'\n" +
  `      value         : "${address}"\n`;

test("a phone release APK is accepted, and one that R8 or the build broke is refused", () => {
  const sdk = mkdtempSync(join(tmpdir(), "android-apk-"));
  try {
    const tools = join(sdk, "build-tools", "35.0.0");
    mkdirSync(tools, { recursive: true });
    for (const name of ["zipalign", "apksigner", "aapt", "dexdump"]) {
      writeFileSync(join(tools, name), tool, { mode: 0o755 });
    }
    const address = "https://stun.swarm-media.tv";
    const cases = [
      ["good", {}, null],
      ["unsigned CI build", { SIGNER: "Android Debug" }, null, { args: ["--unsigned-ok"] }],
      ["debug signature", { SIGNER: "Android Debug" }, /debug-signed/],
      ["debuggable", { DEBUGGABLE: "1" }, /debuggable/],
      ["another package", { PACKAGE: "app.swarm.tv" }, /Wrong package name or version/],
      ["service address dropped", {}, /Wrong service address: none/, { config: "" }],
      ["kwik field removed", {}, /waitForNextFrameTimeout:J is gone/, { kwik: { declared: others } }],
    ];
    const dump = join(sdk, "dex.txt");
    for (const [label, env, refusal, { args = [], config = buildConfig(address), kwik } = {}] of cases) {
      writeFileSync(dump, config + dex(kwik));
      const { status, stderr } = spawnSync("bash", [mobileScript, "app.apk", "1.2.3", "7", ...args], {
        encoding: "utf8",
        env: {
          ...process.env, ANDROID_HOME: sdk, DEX_DUMP: dump, PATH: `${tools}:${process.env.PATH}`,
          PACKAGE: "app.swarm.mobile", ...env,
        },
      });
      assert.equal(status, refusal ? 1 : 0, `${label}: ${stderr}`);
      if (refusal) assert.match(stderr, refusal, label);
    }
  } finally {
    rmSync(sdk, { recursive: true, force: true });
  }
});
