const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { createRequire } = require("node:module");
const test = require("node:test");
const { FAKE_LIBRARY } = require("../../clients/tv-roku/tests/fake_library");
const { installRokuDependencies } = require("../../clients/tv-roku/tests/dependencies");

const roku = path.resolve(__dirname, "../../clients/tv-roku");
const local = createRequire(path.join(roku, "package.json"));
installRokuDependencies();
const { Program } = local("brighterscript");
const brs = path.join(path.dirname(local.resolve("@rokucommunity/brs/package.json")), "bin/cli.js");
const rootDir = path.join(roku, "src");
const files = [
    "source/CatalogGrouping.bs", "source/FamilyMode.bs", "source/CatalogStore.bs",
    "source/Http.bs", "source/Demo.bs", "source/Artwork.bs", "source/CatalogCards.bs",
    "source/QuickAccess.bs", "source/Theme.bs", "source/Connection.bs", "components/tasks/CatalogTask.bs", "components/tasks/StartupTask.bs",
    "components/app/AppState.bs", "components/app/MediaLibrary.bs", "components/screens/BrowseScreen.bs",
];

// Compile in memory so concurrent suites never share a staging directory.
const program = new Program({ rootDir, logLevel: "error" });
// Load Registry for namespace resolution, then use the in-memory registry below.
for (const file of [...files, "source/Registry.bs"]) {
    program.setFile("source/" + path.basename(file), fs.readFileSync(path.join(rootDir, file), "utf8"));
}
program.validate();
const scripts = [];
test.before(async () => {
    for (const file of files) {
        const { code } = await program.getTranspiledFileContents("source/" + path.basename(file));
        scripts.push(code
            .replace(/^(sub|function) (init|doRun)\(/gm, "$1 $2_" + path.basename(file, ".bs") + "(")
            .replaceAll("cachefs:/", "tmp:/")
            .replaceAll("ReadAsciiFile(", "ReadIfPresent(")
            .replaceAll('CreateObject("roSGNode", ', "NodeFor(")
            .replaceAll('CreateObject("roDeviceInfo")', "Device()")
            .replaceAll('CreateObject("roUrlTransfer")', "Transfer()")
            .replaceAll("wait(timeoutMs, port)", "Reply(timeoutMs, port)")
            .replaceAll("type(event)", "event.kind"));
    }
});

// Platform doubles only. The catalog, HTTP request, startup and screen handlers run in brs.
const platform = `
function ReadIfPresent(path)
    for each name in ListDir("tmp:/")
        if "tmp:/" + name = path then return ReadAsciiFile(path)
    end for
    return ""
end function
function Swarm_Registry_LoadSettings()
    return { family: m.family, deviceName: "test" }
end function
function Swarm_Registry_LoadConnection()
    return m.connection
end function
function Swarm_Registry_LoadAuthToken()
    return "fixture-token"
end function
sub Swarm_Registry_ClearConnection()
    m.connection = invalid
end sub
sub Swarm_Registry_ClearAuthToken()
end sub
function Swarm_Registry_WatchSnapshot()
    return {}
end function
function Swarm_Registry_WatchlistSnapshot()
    return {}
end function
function Device()
    return { GetChannelClientId: function()
        return "device"
    end function }
end function
function Transfer()
    return {
        requests: m.requests, enabled: false
        SetUrl: sub(url)
            m.url = url
        end sub
        AddHeader: sub(name, value)
        end sub
        EnableEncodings: sub(enabled)
            m.enabled = enabled
        end sub
        SetMessagePort: sub(port)
        end sub
        AsyncGetToString: function()
            m.requests.Push({ url: m.url, gzip: m.enabled })
            return true
        end function
    }
end function
function Reply(timeout, port)
    if m.status = 0 then return invalid
    return {
        kind: "roUrlEvent", status: m.status, body: m.body
        GetResponseCode: function()
            return m.status
        end function
        GetString: function()
            return m.body
        end function
    }
end function
function NodeFor(kind)
    return {
        children: [], translation: [0, 0], entryUrl: "", text: "", parent: true
        findNode: function(id)
            return NodeFor(id)
        end function
        appendChild: sub(child)
            m.children.Push(child)
        end sub
        getChildCount: function()
            return m.children.Count()
        end function
        removeChildrenIndex: sub(count, start)
            m.children.Clear()
        end sub
        observeField: sub(name, callback)
        end sub
        unobserveField: sub(name)
        end sub
        setField: sub(name, value)
            m[name] = value
        end sub
        hasField: function(name)
            return false
        end function
        setFocus: sub(value)
        end sub
        isInFocusChain: function()
            return true
        end function
        getParent: function()
            return m.parent
        end function
        callFunc: sub(name, args)
            if name = "pushScreen" then m.screen = args.screen
        end sub
    }
end function
function loadLibrary(current)
    m.top = { baseUrl: m.connection.baseUrl, authToken: "fixture-token", serverFingerprint: "home", currentThumbprint: current, knownThumbprint: "" }
    m.requests = []
    doRun_CatalogTask()
    return m.top
end function
sub mountLibrary(state)
    m.top = NodeFor("BrowseScreen")
    state.mediaLibrary = FakeLibrary()
    m.top.appState = state
    m.top.screenData = {}
    init_BrowseScreen()
    maybePopulate()
end sub
sub Main()
    m.connection = { baseUrl: "http://fixture", serverFingerprint: "home" }
    m.family = invalid
    m.status = 200
    m.body = FormatJson({ thumbprint: "one", entries: [
        { kind: "movie", title: "Film", rating: "R", entry_key: "film", fingerprint: "film", added_at_ms: 10 }
        { kind: "episode", title: "Pilot", show_title: "Show", season: 1, episode: 1, entry_key: "pilot", fingerprint: "pilot" }
    ] })
    first = loadLibrary("")
    file = "tmp:/catalog.json"
    result = {}
`;

function run(body) {
    const dir = fs.mkdtempSync(path.join(process.env.CHOMP_SCRATCH_DIR || require("node:os").tmpdir(), "ZzTempRoku"));
    const script = path.join(dir, "ZzTempCatalog.brs");
    try {
        fs.writeFileSync(script, [FAKE_LIBRARY, platform, body, '    print "RESULT " + FormatJson(result)\nend sub', ...scripts].join("\n"));
        const output = execFileSync(process.execPath, [brs, "-r", dir, script], { encoding: "utf8" });
        const line = output.split("\n").find(line => line.startsWith("RESULT "));
        assert.ok(line, output);
        return JSON.parse(line.slice(7));
    } finally {
        fs.rmSync(dir, { recursive: true, force: true });
    }
}

test("damaged but parseable saved catalogs are rejected before publication", () => {
    const cases = run(`
    original = ReadAsciiFile(file)
    for each label in ["emptyEntry", "episodeInMovieShelf"]
        doc = ParseJson(original)
        if label = "emptyEntry" then doc.entries[0] = {}
        if label = "episodeInMovieShelf" then doc.moviesTop[0] = 1
        WriteAsciiFile(file, FormatJson(doc))
        task = loadLibrary("one")
        movie = invalid
        if task.result.moviesTop <> invalid then movie = Swarm_CatalogStore_Unpack(task.result).moviesTop[0].entry_key
        result[label] = { published: task.savedResult <> invalid, requests: m.requests, movie: movie }
    end for`);
    const expected = { published: false, requests: [{ url: "http://fixture/catalog/manifest", gzip: true }], movie: "film" };
    assert.deepEqual(cases, { emptyEntry: expected, episodeInMovieShelf: expected });
});

test("a plain manifest works with encodings enabled and a stricter Kid Mode blocks the cached film", () => {
    const result = run(`
    result.requests = m.requests
    result.first = first.result.entries[0].entry_key
    state = NodeFor("AppState")
    state.Append({ serverFingerprint: "home", serverBaseUrl: m.connection.baseUrl, authToken: "fixture-token", catalogThumbprint: "one" })
    mountLibrary(state)
    screen = m.top
    m.top = m.catalogTask
    m.requests = []
    doRun_CatalogTask()
    m.top = screen
    result.warm = m.requests
    result.saved = m.catalogTask.savedResult.entries[0].entry_key
    m.family = { kinds: { movie: true }, genres: {}, movie: 2, tv: 0 }
    onSavedCatalog()
    result.displayed = LibraryEntries()
    task = loadLibrary("one")
    result.published = task.savedResult <> invalid
    result.filtered = task.result.entries
    result.reloaded = m.requests`);
    assert.deepEqual(result.requests, [{ url: "http://fixture/catalog/manifest", gzip: true }]);
    assert.equal(result.first, "film");
    assert.deepEqual(result.warm, []);
    assert.equal(result.saved, "film");
    assert.deepEqual(result.displayed, []);
    assert.equal(result.published, false);
    assert.deepEqual(result.filtered, []);
    assert.deepEqual(result.reloaded, result.requests);
});

test("forgetting a server or losing demo membership deletes the saved file", () => {
    const result = run(`
    result.saved = ReadAsciiFile(file) <> ""
    m.top = NodeFor("AppState")
    m.top.mediaLibrary = FakeLibrary()
    init_AppState()
    forgetServer({ message: "Forgotten" })
    result.forgotten = ReadIfPresent(file)
    m.connection = { baseUrl: "http://fixture", serverFingerprint: "home", demo: true, serviceUrl: "http://service", swarmId: "demo", accessToken: "fixture", deviceId: "device" }
    loadLibrary("")
    result.demo = ReadAsciiFile(file) <> ""
    m.status = 403
    state = NodeFor("AppState")
    m.top = { appState: state }
    doRun_StartupTask()
    result.expired = ReadIfPresent(file)
    result.screen = state.screen`);
    assert.deepEqual(result, { saved: true, forgotten: "", demo: true, expired: "", screen: "dashboard" });
});

test("an unanswered manifest after a changed startup thumbprint shows the same error state as a cold load", () => {
    const result = run(`
    m.body = FormatJson({ thumbprint: "two", entry_count: 2 })
    for each label in ["cold", "warm"]
        if label = "cold" then DeleteFile(file) else Swarm_CatalogStore_Save(Swarm_CatalogStore_Unpack(first.result))
        state = NodeFor("AppState")
        m.top = { appState: state }
        m.requests = []
        m.status = 200
        doRun_StartupTask()
        mountLibrary(state)
        screen = m.top
        m.top = m.catalogTask
        m.status = 0
        doRun_CatalogTask()
        m.top = screen
        onSavedCatalog()
        shown = m.entryCount
        onCatalogResult()
        result[label] = { shown: shown, requests: m.requests, shelves: m.shelves.Count(), error: m.emptyLabel.visible, loading: m.loadingLabel.visible }
    end for`);
    assert.equal(result.cold.shown, 0);
    assert.equal(result.warm.shown, 2);
    assert.deepEqual(result.cold.requests.map(request => request.url), [
        "http://fixture/catalog/thumbprint", "http://fixture/catalog/manifest",
    ]);
    assert.equal(result.cold.error, true);
    assert.equal(result.cold.loading, false);
    assert.equal(result.cold.shelves, 0);
    assert.deepEqual(result.warm, { ...result.cold, shown: 2 });
});
