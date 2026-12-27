// Issue #786: runs the transpiled Registry.bs in the BrightScript interpreter
// against a registry stand-in with a size limit, like the device's.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

const staging = path.resolve(__dirname, "../out/.roku-deploy-staging");
const brs = path.resolve(__dirname, "../node_modules/@rokucommunity/brs/bin/cli.js");

// Writes are visible at once and last only once a flush succeeds. A flush
// fails when everything no longer fits, or while m.failFlushes is above zero.
const STAND_IN = `
' The device writes non-ASCII characters as escapes; this interpreter does not.
function DeviceJson(value)
    return FormatJson(value).Replace("é", "\\u00e9")
end function
function RegistryUsed()
    used = 0
    for each name in m.staged
        for each key in m.staged[name]
            used = used + Len(key) + Len(m.staged[name][key])
        end for
    end for
    return used
end function
' FormatJson in this interpreter does not escape quotes inside strings, so
' stores are copied and printed value by value.
function CopyStore(store)
    copy = {}
    for each name in store
        copy[name] = {}
        for each key in store[name]
            copy[name][key] = store[name][key]
        end for
    end for
    return copy
end function
sub PrintStore(tag, store)
    for each name in store
        for each key in store[name]
            print tag; " "; name; " "; key; " "; store[name][key]
        end for
    end for
end sub
function FakeRegistry()
    if m.spaceUnknown = true then return invalid
    return { GetSpaceAvailable: function()
        root = GetGlobalAA()
        if root.reported <> invalid then return root.reported
        return root.limit - RegistryUsed()
    end function }
end function
function FakeSection(name)
    if m.staged[name] = invalid then m.staged[name] = {}
    return {
        name: name
        Exists: function(key)
            root = GetGlobalAA()
            return root.staged[m.name].DoesExist(key)
        end function
        Read: function(key)
            root = GetGlobalAA()
            return root.staged[m.name][key]
        end function
        Write: function(key, value)
            root = GetGlobalAA()
            root.staged[m.name][key] = value
            return true
        end function
        Delete: function(key)
            root = GetGlobalAA()
            return root.staged[m.name].Delete(key)
        end function
        Flush: function()
            root = GetGlobalAA()
            if root.failFlushes > 0
                root.failFlushes = root.failFlushes - 1
                return false
            end if
            if RegistryUsed() > root.limit then return false
            root.disk = CopyStore(root.staged)
            return true
        end function
    }
end function
`;

// Records exactly as the version before this change wrote them.
const record = (updatedAt, watched) => ({ positionsecs: watched ? 990 : 120, durationsecs: 1000, watched, updatedat: updatedAt, showtitle: null, season: null, episode: null });
const stamps = (...names) => Object.fromEntries(names.map((name, i) => [name, { updatedAt: i + 1 }]));

function saved() {
    return {
        swarm_auth: { token: "secret-token" },
        swarm_conn: { connection: JSON.stringify({ baseUrl: "http://192.0.2.1", httpCaPem: "secret-pem" }) },
        swarm_settings: { settings: JSON.stringify({ deviceName: "Den" }) },
        swarm_watch: { entries: JSON.stringify({
            oldUnfinished: record(1, false), oldDone: record(2, true), newDone: record(3, true), newUnfinished: record(4, false),
        }) },
        swarm_lists: { liked: JSON.stringify(stamps("likedOne")), watchlist: JSON.stringify(stamps("movie:listed")) },
        swarm_notify: { resolved: JSON.stringify(stamps("noticeOne", "noticeTwo")) },
    };
}
const sizeOf = (store) => Object.values(store).flatMap(Object.entries).reduce((n, [k, v]) => n + k.length + v.length, 0);

// Runs `body` over a registry holding `store`, with `spare` bytes unused.
// `extra` is more BrightScript to load beside it.
function run({ store = saved(), spare = 100000, failFlushes = 0, extra = "", body }) {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-"));
    try {
        const source = path.join(directory, "Registry.brs");
        fs.writeFileSync(source, fs.readFileSync(path.join(staging, "source/Registry.brs"), "utf8")
            .replace(/\bFormatJson\(/g, "DeviceJson(")
            .replace(/CreateObject\("roRegistrySection", /g, "FakeSection(")
            .replace(/CreateObject\("roRegistry"\)/g, "FakeRegistry()"));
        const main = path.join(directory, "main.brs");
        fs.writeFileSync(main, `${STAND_IN}
${extra}
sub Main()
    m.staged = ParseJson(ReadAsciiFile("tmp:/seed.json"))
    m.disk = CopyStore(m.staged)
    m.limit = ${sizeOf(store) + spare}
    m.failFlushes = ${failFlushes}
    result = {}
${body}
    PrintStore("DISK", m.disk)
    PrintStore("STAGED", m.staged)
    print "RESULT " + FormatJson(result)
end sub
`.replace('ReadAsciiFile("tmp:/seed.json")', () => `"${JSON.stringify(store).replace(/"/g, '""')}"`));
        const output = execFileSync(process.execPath, [brs, source, main], { encoding: "utf8", maxBuffer: 1 << 26 });
        const lines = output.split("\n");
        const read = (tag) => {
            const store = {};
            for (const text of lines.filter((text) => text.startsWith(tag + " "))) {
                const [, section, key, value] = text.match(/^\S+ (\S+) (\S+) (.*)$/);
                (store[section] ??= {})[key] = value;
            }
            return store;
        };
        const result = lines.find((text) => text.startsWith("RESULT "));
        assert.ok(result, `BrightScript printed no result:\n${output}`);
        const parse = (store) => {
            const map = (section, key) => JSON.parse(store[section][key] ?? "{}");
            return {
                raw: store,
                watch: Object.keys(map("swarm_watch", "entries")).sort(),
                liked: Object.keys(map("swarm_lists", "liked")),
                watchlist: Object.keys(map("swarm_lists", "watchlist")),
                notices: Object.keys(map("swarm_notify", "resolved")),
            };
        };
        return { disk: parse(read("DISK")), staged: parse(read("STAGED")), result: JSON.parse(result.slice(7)), output };
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

const PROGRESS = `    Swarm_Registry_SetWatchState("fresh", 30.0, 1000.0)`;
const assertKeptPrivate = (store) => {
    for (const section of ["swarm_auth", "swarm_conn", "swarm_settings"]) assert.deepEqual(store.raw[section], saved()[section]);
};

test("with storage nearly full, new progress is saved and the least useful records go first", () => {
    // `spare` is what is free before the save; the app keeps 4096 bytes free.
    const cases = [
        { label: "room to spare", spare: 8000, gone: [] },
        { label: "old notification", spare: 4210, gone: ["noticeOne"] },
        { label: "all notifications, then the oldest finished title", spare: 4130, gone: ["noticeOne", "noticeTwo", "oldDone"] },
        { label: "finished before older unfinished", spare: 3960, gone: ["noticeOne", "noticeTwo", "oldDone", "newDone"] },
        { label: "unfinished before likes and watchlist", spare: 3700, gone: ["noticeOne", "noticeTwo", "oldDone", "newDone", "oldUnfinished", "newUnfinished"] },
        { label: "likes and watchlist last", spare: 3000, gone: ["noticeOne", "noticeTwo", "oldDone", "newDone", "oldUnfinished", "newUnfinished", "likedOne", "movie:listed"] },
    ];
    const all = ["noticeOne", "noticeTwo", "oldDone", "newDone", "oldUnfinished", "newUnfinished", "likedOne", "movie:listed"];
    for (const { label, spare, gone } of cases) {
        const { disk } = run({ spare, body: PROGRESS });
        const left = [...disk.notices, ...disk.watch, ...disk.liked, ...disk.watchlist];
        assert.ok(disk.watch.includes("fresh"), label);
        assert.deepEqual(all.filter((name) => !left.includes(name)), gone, label);
        assertKeptPrivate(disk);
    }
});

test("a failed flush makes room and tries once more", () => {
    const cases = [
        ["one failure", { failFlushes: 1 }],
        ["over the limit", { spare: 20, body: `    m.reported = 100000\n${PROGRESS}` }],
        ["over the limit, free space unknown", { spare: 20, body: `    m.spaceUnknown = true\n${PROGRESS}` }],
    ];
    for (const [label, options] of cases) {
        const { disk, output } = run({ body: PROGRESS, ...options });
        assert.ok(disk.watch.includes("fresh"), label);
        assert.ok(!output.includes("could not"), label);
        // Nothing reports a shortage, so only the least useful go.
        assert.deepEqual(disk.watch, ["fresh", "newUnfinished", "oldUnfinished"], label);
        assert.deepEqual([disk.liked, disk.watchlist], [["likedOne"], ["movie:listed"]], label);
        assertKeptPrivate(disk);
    }
});

test("a save that cannot work costs no history", () => {
    const pair = (length) => `    Swarm_Registry_SaveConnection({ httpCaPem: String(${length}, "x") })`;
    const title = (length) => `    Swarm_Registry_SetWatchState("fresh", 30.0, 1000.0, String(${length}, "x"), 1, 1)`;
    const cases = [
        // Values a hostile server could send. All but the first fit, but only
        // in the space kept free, so history would be dropped to restore it.
        ["huge certificate", { spare: 5000, body: pair(40000) }],
        ["large certificate", { spare: 5000, body: pair(5000) }],
        ["large token", { spare: 5000, body: `    Swarm_Registry_SaveAuthToken(String(5000, "x"))` }],
        ["large show title", { spare: 5000, body: title(5000) }],
        ["large liked fingerprint", { spare: 5000, body: `    Swarm_Registry_SetLiked(String(5000, "x"), true)` }],
        // Short, but six times as long once saved.
        ["liked fingerprint that grows when saved", { spare: 4300, body: `    Swarm_Registry_SetLiked(String(700, "é"), true)` }],
        // Larger than everything that could be dropped.
        ["settings that cannot fit", { spare: 100, body: `    Swarm_Registry_SaveSettings({ deviceName: String(9000, "x") })` }],
        // The dropped records are flushed, then the save itself fails again.
        ["retry fails after room was made", { spare: 20, body: `    m.reported = 100000\n${title(1500)}` }],
    ];
    for (const [label, options] of cases) {
        const { disk, staged, output } = run(options);
        for (const store of [disk, staged]) {
            for (const [section, values] of Object.entries(saved())) {
                for (const [key, value] of Object.entries(values)) assert.equal(store.raw[section][key], value, `${label}: ${section}`);
            }
        }
        assert.match(output, /Registry: could not save swarm_/, label);
    }
});

test("pairing refuses a server reply that is too large to save", () => {
    const cases = [
        ["usual size", 1400, 64, "approved"],
        ["large certificate", 5000, 64, "error"],
        ["large token", 1400, 5000, "error"],
    ];
    const task = fs.readFileSync(path.join(staging, "components/tasks/PairingTask.brs"), "utf8").replace("sleep(2000)", "sleep(1)");
    for (const [label, certificate, token, status] of cases) {
        const { result } = run({ extra: `${task}
function Swarm_Http_PostJson(url, body)
    if Right(url, 6) = "/begin" then return { ok: true, status: 200, json: { activation_id: "a", poll_token: "p", code: "12345678", expires_in_seconds: 60 } }
    return { ok: true, status: 200, json: { status: "approved", http_ca_pem: String(${certificate}, "x"), token: String(${token}, "x") } }
end function
`, body: `    m.top = { baseUrl: "http://192.0.2.66", deviceName: "Den", cancelRequested: false }
    doRun()
    result.status = m.top.pairingState.status` });
        assert.equal(result.status, status, label);
    }
});

test("a save that keeps failing leaves earlier data readable and logs no secrets", () => {
    const cases = [
        ["progress", PROGRESS],
        ["like", `    Swarm_Registry_SetLiked("another", true)`],
        ["token", `    Swarm_Registry_SaveAuthToken("new-secret")`],
        ["pairing", `    Swarm_Registry_SaveConnection({ httpCaPem: "new-secret" })`],
        ["settings", `    Swarm_Registry_SaveSettings({ deviceName: "Attic" })`],
    ];
    for (const [label, body] of cases) {
        const { disk, staged, output } = run({ failFlushes: 1000, body });
        for (const store of [disk, staged]) assert.deepEqual(store.raw, saved(), label);
        assert.match(output, /Registry: could not save swarm_/, label);
        assert.doesNotMatch(output.split("\n").filter((text) => text.startsWith("Registry:")).join(), /secret/, label);
    }
});

test("records saved by the previous version are read after the update", () => {
    const store = saved();
    store.swarm_watch.entries = JSON.stringify({ old: record(5, false), done: record(6, true) });
    const { result, disk } = run({ store, body: `    result.position = Swarm_Registry_GetWatchState("old").positionSecs
    result.done = Swarm_Registry_GetWatchState("done").watched
    result.liked = Swarm_Registry_IsLiked("likedOne")
    result.listed = Swarm_Registry_IsWatchlisted("movie:listed")
${PROGRESS}` });
    assert.deepEqual(result, { position: 120, done: true, liked: true, listed: true });
    assert.deepEqual(disk.watch, ["done", "fresh", "old"]);
});
