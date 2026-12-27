#!/usr/bin/env node
// Checks that an optimized Android APK (Fire TV, or phone and tablet) still holds what SWARM changes inside
// kwik by reflection (core/.../transport/KwikFlowControl.kt and
// configureKwikStreamReadTimeout in PeerQuicClient.kt). Both carry on silently
// when a lookup fails, so an R8 rule that no longer covers kwik would only show
// as slow or stalling streams. A field must also still be read by the shipped
// code: writing one that R8 folded into its readers changes nothing. And SWARM's
// own shipped code must look up exactly the members listed here, so a lookup
// that asks for something else, or one added without a line below, is refused.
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
const lookups = []; // what SWARM's transport code asks reflection for
const registers = new Map(); // names and classes held in the current method
let transport; // whether the current method is SWARM's transport code
let hasTransport = false;
let result;
let owner;
let name;
let type;

// Follows one instruction of the transport code and records the lookups it makes.
function trace(op, operands) {
  if (op.startsWith("invoke")) {
    const [first, second] = operands.match(/\{(.*?)\}/)[1].split(", ").map((register) => registers.get(register));
    result = operands.includes("Ljava/lang/Class;.forName:") ? first?.replaceAll(".", "/") : undefined;
    // Class.getDeclaredField, or SWARM's findField around it; the same for methods.
    const kind = operands.match(/\.(?:getDeclared|(?:access\$)?find)(Field|Method):/)?.[1];
    // findField passes on the name it was given, so only its callers have one.
    if (kind && second) lookups.push({ kind, cls: first, name: second });
    return;
  }
  const register = operands.match(/^v\d+/)?.[0];
  if (op === "move-result-object") registers.set(register, result);
  else if (op.startsWith("const-string")) registers.set(register, operands.match(/"(.*)" \/\/ string@/)[1]);
  else if (op === "const-class") registers.set(register, operands.match(/ L([^;]+);/)?.[1]);
  else if (!/^(if|[ais]put|return|throw|monitor|check-cast)/.test(op)) registers.delete(register);
}

for await (const line of createInterface({ input: dump.stdout, crlfDelay: Infinity })) {
  const method = line.match(/\|\[[0-9a-f]+\] (\S+)/);
  if (method) {
    transport = method[1].startsWith("app.swarm.tv.core.transport.");
    hasTransport ||= transport;
    registers.clear();
    continue;
  }
  if (transport) {
    const instruction = line.match(/\|[0-9a-f]+: (\S+) (.*)/);
    if (instruction) trace(instruction[1], instruction[2]);
  }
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

// The class is unknown for a lookup on `getClass()`, so then the name decides.
const matches = (lookup, [kind, cls, member]) =>
  lookup.kind === kind && lookup.name === member && (lookup.cls ?? cls) === cls;
const targets = [...fields.map((field) => ["Field", ...field]), ...methods.map((method) => ["Method", ...method])];
// Without the transport code the app cannot stream at all, so that is not a
// silent failure. Test stand-ins for dexdump that list only kwik rely on this.
if (hasTransport) {
  for (const target of targets) {
    if (!lookups.some((lookup) => matches(lookup, target))) missing.push(`${target[1]}.${target[2]} is never looked up`);
  }
}
for (const lookup of lookups) {
  if (!targets.some((target) => matches(lookup, target))) {
    missing.push(`${lookup.cls ?? "an object"}.${lookup.name} is looked up but not listed in this check`);
  }
}

if (status !== 0) {
  console.error(`dexdump failed (${status}).`);
  process.exit(1);
}
if (missing.length) {
  console.error("SWARM's kwik settings may not apply in this APK. Check clients/tv-android/proguard-shared.pro and the lookups:");
  for (const problem of missing) console.error(`  ${problem}`);
  process.exit(1);
}
console.log("kwik reflection targets are intact.");
