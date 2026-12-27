// Issue #786: "Remove the least useful records first: old notifications, then
// finished titles from longest ago. Keep unfinished titles, likes and the
// watchlist as long as possible."
//
// The fingerprint a record is saved under comes from the server's catalog.
// Registry.bs refuses a record over 2 KB, so that one value from a hostile
// server cannot push out the history. Roku's FormatJson writes each non-ASCII
// character as six ("\u00e9"), so the size that counts is the escaped one.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const { createRequire } = require("node:module");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const roku = path.resolve(__dirname, "../../../clients/tv-roku");
const local = createRequire(path.join(roku, "package.json"));
const { Program } = local("brighterscript");
const brs = path.join(path.dirname(local.resolve("@rokucommunity/brs/package.json")), "bin/cli.js");

// The registry is 32 KB for the whole app. A flush fails when it is over that.
// The interpreter's FormatJson leaves non-ASCII characters alone, so the only
// one used here is escaped as the device does it.
const STAND_IN = `
function DeviceJson(value)
    return FormatJson(value).Replace("é", "\\u00e9")
end function
function RegistryUsed()
    used = 0
    for each name in m.store
        for each key in m.store[name]
            used = used + Len(key) + Len(m.store[name][key])
        end for
    end for
    return used
end function
function FakeRegistry()
    return { GetSpaceAvailable: function()
        return 32768 - RegistryUsed()
    end function }
end function
function FakeSection(name)
    if m.store[name] = invalid then m.store[name] = {}
    return {
        name: name
        Exists: function(key)
            root = GetGlobalAA()
            return root.store[m.name].DoesExist(key)
        end function
        Read: function(key)
            root = GetGlobalAA()
            return root.store[m.name][key]
        end function
        Write: function(key, value)
            root = GetGlobalAA()
            root.store[m.name][key] = value
            return true
        end function
        Delete: function(key)
            root = GetGlobalAA()
            return root.store[m.name].Delete(key)
        end function
        Flush: function()
            return RegistryUsed() <= 32768
        end function
    }
end function
`;

const fingerprint = (group, i) => `${group}${String(i).padStart(3, "0")}`.padEnd(64, "0");
const many = (group, count, value) => Object.fromEntries(Array.from({ length: count }, (_, i) => [fingerprint(group, i), value(i)]));
const record = (updatedat, watched) => ({ positionsecs: watched ? 990 : 120, durationsecs: 1000, watched, updatedat, showtitle: null, season: null, episode: null });
// Full up to the 4 KB kept free. The finished titles alone are over 4 KB, more
// than any record within the limit needs, so nothing else has to go.
const WATCH = { ...many("done", 25, (i) => record(1000 + i, true)), ...many("half", 40, (i) => record(1 + i, false)) };
const LIKED = many("like", 100, (i) => ({ updatedat: 1 + i }));
const LISTED = many("list", 40, (i) => ({ updatedat: 1 + i }));
const SAVED = {
    swarm_watch: { entries: JSON.stringify(WATCH) },
    swarm_lists: { liked: JSON.stringify(LIKED), watchlist: JSON.stringify(LISTED) },
};
const used = Object.values(SAVED).flatMap(Object.entries).reduce((sum, [key, value]) => sum + key.length + value.length, 0);
SAVED.swarm_settings = { settings: "" };
SAVED.swarm_settings.settings = JSON.stringify({ devicename: "x".repeat(32768 - 4096 - used - "settings".length - 17) });

let registry;
test.before(async () => {
    // Compiled in memory, so concurrent suites never share a staging folder.
    const program = new Program({ rootDir: path.join(roku, "src"), logLevel: "error" });
    program.setFile("source/Registry.bs", fs.readFileSync(path.join(roku, "src/source/Registry.bs"), "utf8"));
    program.validate();
    const { code } = await program.getTranspiledFileContents("source/Registry.bs");
    registry = code
        .replace(/\bFormatJson\(/g, "DeviceJson(")
        .replace(/CreateObject\("roRegistrySection", /g, "FakeSection(")
        .replace(/CreateObject\("roRegistry"\)/g, "FakeRegistry()");
});

// How many records of each kind are left after `body`.
function left(body) {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-786-escaped-"));
    try {
        const source = path.join(directory, "Registry.brs");
        const main = path.join(directory, "main.brs");
        fs.writeFileSync(source, registry);
        fs.writeFileSync(main, `${STAND_IN}
sub Main()
    m.store = ParseJson("${JSON.stringify(SAVED).replace(/"/g, '""')}")
    print "FREE "; FakeRegistry().GetSpaceAvailable()
    ${body}
    print "RESULT " + FormatJson([Swarm_Registry_WatchSnapshot().Keys(), Swarm_Registry_ReadMap("swarm_lists", "liked").Keys(), Swarm_Registry_WatchlistSnapshot().Keys()])
end sub
`);
        const output = execFileSync(process.execPath, [brs, source, main], { encoding: "utf8" });
        const line = output.split("\n").find((text) => text.startsWith("RESULT "));
        assert.ok(line, `BrightScript printed no result:\n${output}`);
        assert.match(output, /^FREE +4096$/m, "the history starts at the space kept free");
        const keys = JSON.parse(line.slice(7)).flat();
        const count = (group) => keys.filter((key) => key.startsWith(group)).length;
        return { saved: keys.includes("new"), unfinished: count("half"), liked: count("like"), listed: count("list") };
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

const HOSTILE = `String(1800, "é")`;
const cases = [
    // Shows that the stand-in saves an ordinary title at the cost of finished ones.
    ["playing an ordinary title", `Swarm_Registry_SetWatchState("new", 30.0, 1000.0)`, true],
    ["playing a title with a hostile fingerprint", `Swarm_Registry_SetWatchState(${HOSTILE}, 30.0, 1000.0)`, false],
    ["liking a title with a hostile fingerprint", `Swarm_Registry_SetLiked(${HOSTILE}, true)`, false],
    ["listing a title with a hostile fingerprint", `Swarm_Registry_SetWatchlisted("movie:" + ${HOSTILE}, true)`, false],
];
for (const [label, body, saved] of cases) {
    test(`one title keeps unfinished titles, likes and the watchlist: ${label}`, () => {
        assert.deepEqual(left(body), { saved, unfinished: 40, liked: 100, listed: 40 });
    });
}
