// Issue #786: "Remove the least useful records first: old notifications, then
// finished titles from longest ago. Keep unfinished titles, likes and the
// watchlist as long as possible."
//
// One flush fails while the registry still has plenty of free space, and the
// next works. Nothing then calls for dropping unfinished titles, likes or the
// watchlist. Notifications and finished titles may go: the issue asks for room
// to be made before the second try.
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

// A registry with 100,000 bytes free whose first flush fails.
const STAND_IN = `
function FakeRegistry()
    return { GetSpaceAvailable: function()
        return 100000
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
            root = GetGlobalAA()
            root.flushes = root.flushes + 1
            return root.flushes > 1
        end function
    }
end function
`;

const record = (updatedat, watched) => ({ positionsecs: watched ? 990 : 120, durationsecs: 1000, watched, updatedat, showtitle: null, season: null, episode: null });
const SAVED = {
    swarm_auth: { token: "old-token" },
    swarm_settings: { settings: JSON.stringify({ devicename: "Den" }) },
    swarm_watch: { entries: JSON.stringify({ halfway: record(1, false), done: record(2, true) }) },
    swarm_lists: { liked: JSON.stringify({ likedfilm: { updatedat: 1 } }), watchlist: JSON.stringify({ "movie:listed": { updatedat: 1 } }) },
    swarm_notify: { resolved: JSON.stringify({ notice: { updatedat: 1, dismissed: true } }) },
};

let registry;
test.before(async () => {
    // Compiled in memory, so concurrent suites never share a staging folder.
    const program = new Program({ rootDir: path.join(roku, "src"), logLevel: "error" });
    program.setFile("source/Registry.bs", fs.readFileSync(path.join(roku, "src/source/Registry.bs"), "utf8"));
    program.validate();
    const { code } = await program.getTranspiledFileContents("source/Registry.bs");
    registry = code
        .replace(/CreateObject\("roRegistrySection", /g, "FakeSection(")
        .replace(/CreateObject\("roRegistry"\)/g, "FakeRegistry()");
});

function run(body) {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-786-"));
    try {
        const source = path.join(directory, "Registry.brs");
        const main = path.join(directory, "main.brs");
        fs.writeFileSync(source, registry);
        fs.writeFileSync(main, `${STAND_IN}
sub Main()
    m.store = ParseJson("${JSON.stringify(SAVED).replace(/"/g, '""')}")
    m.flushes = 0
    ${body}
    result = {
        flushes: m.flushes
        halfway: Swarm_Registry_GetWatchState("halfway") <> invalid
        fresh: Swarm_Registry_GetWatchState("fresh") <> invalid
        liked: Swarm_Registry_IsLiked("likedfilm")
        listed: Swarm_Registry_IsWatchlisted("movie:listed")
        token: Swarm_Registry_LoadAuthToken()
        deviceName: Swarm_Registry_LoadSettings().deviceName
    }
    print "RESULT " + FormatJson(result)
end sub
`);
        const output = execFileSync(process.execPath, [brs, source, main], { encoding: "utf8" });
        const line = output.split("\n").find((text) => text.startsWith("RESULT "));
        assert.ok(line, `BrightScript printed no result:\n${output}`);
        return Object.fromEntries(Object.entries(JSON.parse(line.slice(7))).map(([key, value]) => [key.toLowerCase(), value]));
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

const cases = [
    ["saving progress", `Swarm_Registry_SetWatchState("fresh", 30.0, 1000.0)`, { fresh: true }],
    ["saving a setting", `Swarm_Registry_SaveSettings({ deviceName: "Attic" })`, { devicename: "Attic" }],
    ["saving the token", `Swarm_Registry_SaveAuthToken("new-token")`, { token: "new-token" }],
    ["signing out", `Swarm_Registry_ClearAuthToken()`, { token: null }],
];
for (const [label, body, expected] of cases) {
    test(`one failed flush with plenty of free space keeps unfinished titles, likes and the watchlist: ${label}`, () => {
        const result = run(body);
        assert.ok(result.flushes > 1, "the failed flush was tried again");
        for (const [key, value] of Object.entries(expected)) assert.equal(result[key], value, `the retry saved ${key}`);
        assert.deepEqual(
            { halfway: result.halfway, liked: result.liked, listed: result.listed },
            { halfway: true, liked: true, listed: true },
        );
    });
}
