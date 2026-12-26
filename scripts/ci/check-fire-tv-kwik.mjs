#!/usr/bin/env node
// Checks that the optimized Fire TV APK still holds what SWARM changes inside
// kwik by reflection (core/.../transport/KwikFlowControl.kt and
// configureKwikStreamReadTimeout in PeerQuicClient.kt). Both carry on silently
// when a lookup fails, so an R8 rule that no longer covers kwik would only show
// as slow or stalling streams. A field must also still be read by the shipped
// code: writing one that R8 folded into its readers changes nothing.
//
// Usage: check-fire-tv-kwik.mjs DEXDUMP APK
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

const stream = "tech/kwik/core/stream/StreamInputStreamImpl";
const quicStream = "tech/kwik/core/stream/QuicStreamImpl";
const manager = "tech/kwik/core/stream/StreamManager";
const properties = "tech/kwik/core/impl/ClientConnectionConfig";

// [class, field, type, what else must hold]
const fields = [
  [stream, "waitForNextFrameTimeout", "J", { isStatic: true, written: true }],
  ["tech/kwik/core/impl/QuicClientConnectionImpl$BuilderImpl", "connectionProperties", `L${properties};`],
  [stream, "receiveBuffer", "Ltech/kwik/core/stream/ReceiveBuffer;"],
  [stream, "largestOffsetReceived", "J"],
  [stream, "finalSize", "J"],
  [stream, "closed", "Z"],
  [stream, "reset", "Z"],
  [stream, "aborted", "Z"],
  [stream, "addMonitor", "Ljava/lang/Object;"],
  [quicStream, "streamManager", `L${manager};`],
  [quicStream, "outputClosed", "Z", { written: true }],
  [manager, "streams", "Ljava/util/Map;"],
];

// [class, method, signature]
const methods = [
  [properties, "setMaxConnectionBufferSize", "(J)V"],
  [properties, "maxConnectionBufferSize", "()J"],
  [manager, "updateConnectionFlowControl", "(I)V"],
  ["tech/kwik/core/stream/ReceiveBuffer", "readOffset", "()J"],
];

const [dexdump, apk] = process.argv.slice(2);
const dump = spawn(dexdump, ["-d", apk], { stdio: ["ignore", "pipe", "inherit"] });
const finished = new Promise((resolve, reject) => {
  dump.on("error", reject);
  dump.on("close", resolve);
});

const members = new Map(); // "class.name:type" -> access flags
const read = new Set(); // fields some instruction reads
let owner;
let name;
let type;
for await (const line of createInterface({ input: dump.stdout, crlfDelay: Infinity })) {
  const get = line.match(/\|[0-9a-f]+: [is]get\S* .*, L([^;]+);\.([^:]+):(\S+) \/\/ field@/);
  if (get) {
    read.add(`${get[1]}.${get[2]}:${get[3]}`);
    continue;
  }
  const entry = line.match(/^\s+(Class descriptor|name|type|access)\s+: (.*)$/);
  if (!entry) continue;
  const [, key, value] = entry;
  if (key === "Class descriptor") owner = value.slice(2, -2);
  else if (key === "name") name = value.slice(1, -1);
  else if (key === "type") type = value.slice(1, -1);
  else if (name !== undefined) {
    // The class's own access line comes before any member name.
    members.set(`${owner}.${name}:${type}`, value);
    name = undefined;
  }
}
const status = await finished;

const missing = [];
for (const [cls, field, fieldType, { isStatic = false, written = false } = {}] of fields) {
  const id = `${cls}.${field}:${fieldType}`;
  const access = members.get(id);
  if (access === undefined) missing.push(`${id} is gone`);
  else if (/\bSTATIC\b/.test(access) !== isStatic) missing.push(`${id} is ${isStatic ? "no longer" : "now"} static`);
  else if (written && /\bFINAL\b/.test(access)) missing.push(`${id} is final`);
  else if (!read.has(id)) missing.push(`${id} is never read`);
}
for (const [cls, method, signature] of methods) {
  const id = `${cls}.${method}:${signature}`;
  if (!members.has(id)) missing.push(`${id} is gone`);
}

if (status !== 0) {
  console.error(`dexdump failed (${status}).`);
  process.exit(1);
}
if (missing.length) {
  console.error("SWARM's kwik settings would not apply in this APK. Check app/proguard-rules.pro:");
  for (const problem of missing) console.error(`  ${problem}`);
  process.exit(1);
}
console.log("kwik reflection targets are intact.");
