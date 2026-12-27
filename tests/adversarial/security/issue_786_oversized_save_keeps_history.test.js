// Issue #786: "Check the result of every write and flush. If one fails, make
// room, try once more, and log it if it still fails. What was saved before must
// stay readable."
//
// The certificate and token come from whichever server the viewer pairs with,
// and titles from its catalog. None has a size limit, so a hostile server can
// send a value larger than the whole registry. No amount of room makes that
// save work, so it must not cost the viewer their history. Notifications and
// finished titles may go, as the issue asks for room before the second try.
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

// Writes are visible at once and reach m.disk only when everything fits in
// Roku's 32 KB for the whole app.
const STAND_IN = `
function RegistryUsed()
    used = 0
    for each name in m.staged
        for each key in m.staged[name]
            used = used + Len(key) + Len(m.staged[name][key])
        end for
    end for
    return used
end function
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
function FakeRegistry()
    return { GetSpaceAvailable: function()
        root = GetGlobalAA()
        return 32768 - RegistryUsed()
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
            if RegistryUsed() > 32768 then return false
            root.disk = CopyStore(root.staged)
            return true
        end function
    }
end function
`;

const record = (updatedat, watched) => ({ positionsecs: watched ? 990 : 120, durationsecs: 1000, watched, updatedat, showtitle: null, season: null, episode: null });
const SAVED = {
    swarm_auth: { token: "old-token" },
    swarm_conn: { connection: JSON.stringify({ baseurl: "http://192.0.2.1", servername: "Den" }) },
    swarm_settings: { settings: JSON.stringify({ devicename: "Den TV" }) },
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

// What the next launch reads after `body` ran.
function afterRestart(body) {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-786-security-"));
    try {
        const source = path.join(directory, "Registry.brs");
        const main = path.join(directory, "main.brs");
        fs.writeFileSync(source, registry);
        fs.writeFileSync(main, `${STAND_IN}
sub Main()
    m.staged = ParseJson("${JSON.stringify(SAVED).replace(/"/g, '""')}")
    m.disk = CopyStore(m.staged)
    ${body}
    m.staged = CopyStore(m.disk)
    print "RESULT " + FormatJson({
        halfway: Swarm_Registry_GetWatchState("halfway") <> invalid
        liked: Swarm_Registry_IsLiked("likedfilm")
        listed: Swarm_Registry_IsWatchlisted("movie:listed")
        device: Swarm_Registry_LoadSettings().deviceName
        server: Swarm_Registry_LoadConnection().baseUrl
    })
end sub
`);
        const output = execFileSync(process.execPath, [brs, source, main], { encoding: "utf8" });
        const line = output.split("\n").find((text) => text.startsWith("RESULT "));
        assert.ok(line, `BrightScript printed no result:\n${output}`);
        return JSON.parse(line.slice(7));
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

const pair = (certificate, token) => `Swarm_Registry_SaveConnection({ baseUrl: "http://192.0.2.66", serverName: "Den", httpCaPem: ${certificate} })
    Swarm_Registry_SaveAuthToken(${token})`;
const cases = [
    // Shows that the stand-in accepts a pairing of the usual size.
    ["an ordinary pairing", pair(`String(1400, "x")`, `"new-token"`), { server: "http://192.0.2.66" }],
    ["a certificate larger than the registry", pair(`String(40000, "x")`, `"new-token"`), {}],
    ["a token larger than the registry", pair(`""`, `String(40000, "x")`), {}],
    ["a show title larger than the registry", `Swarm_Registry_SetWatchState("fresh", 30.0, 1000.0, String(40000, "x"), 1, 1)`, {}],
];
for (const [label, body, expected] of cases) {
    test(`a server cannot erase unfinished titles, likes and the watchlist: ${label}`, () => {
        const { server, ...kept } = afterRestart(body);
        if (expected.server) assert.equal(server, expected.server);
        assert.deepEqual(kept, { halfway: true, liked: true, listed: true, device: "Den TV" });
    });
}
