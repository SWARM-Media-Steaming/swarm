// Runs the real catalog code (saved copy, CatalogTask, BrowseScreen update and
// sorts) headlessly from the transpiled build. `npm test` builds first. Only
// the platform is stood in for: the server, registry and SceneGraph nodes.
const assert = require("node:assert");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const staging = path.join(__dirname, "..", "out", ".roku-deploy-staging");
const brs = path.join(path.dirname(require.resolve("@rokucommunity/brs/package.json")), "bin", "cli.js");

// A BrightScript expression for any JSON value.
const literal = (value) => `ParseJson("${JSON.stringify(value).replace(/"/g, '""')}")`;

const STUBS = `
function Swarm_Registry_LoadSettings()
    return { family: m.family }
end function
function Swarm_Registry_LoadConnection()
    return { serverFingerprint: m.savedServer }
end function
function Swarm_Registry_WatchSnapshot()
    return {}
end function
function Swarm_Registry_WatchlistSnapshot()
    return {}
end function
function Swarm_Http_Get(url, token)
    m.requests.Push("thumbprint")
    if m.offline then return { ok: false, status: 0, json: invalid }
    return { ok: true, status: 200, json: { thumbprint: m.thumbprint } }
end function
function Swarm_Http_GetCompressed(url, token)
    m.requests.Push("manifest")
    if m.offline then return { ok: false, status: 0, json: invalid }
    return { ok: true, status: 200, body: "", json: { thumbprint: m.thumbprint, entries: ParseJson(m.manifest) } }
end function
`;

// On a Roku a missing file reads as ""; the headless runner throws instead.
const READ = `
function TestRead(path)
    for each name in ListDir("tmp:/")
        if "tmp:/" + name = path then return ReadAsciiFile(path)
    end for
    return ""
end function
`;

// A bundle's views by entry key, to compare two bundles.
const SUMMARY = `
function keysOf(items)
    keys = []
    for each item in items
        if item.entry_key <> invalid
            keys.Push(item.entry_key)
        else if item.episodes <> invalid
            keys.Push([item.title, keysOf(item.episodes)])
        else
            keys.Push([item.artist, keysOf(item.tracks)])
        end if
    end for
    return keys
end function
function summary(bundle)
    views = {}
    for each name in ["entries", "moviesTop", "showGroups", "artistGroups", "recentMovies", "recentShows", "recentArtists"]
        views[name] = keysOf(bundle[name])
    end for
    views.movieGenres = bundle.movieGenres
    return views
end function
`;

// SceneGraph nodes, as far as BrowseScreen uses them.
const NODES = `
function FakeNode(kind)
    return {
        kind: kind, children: [], translation: [0, 0], first: invalid, entryUrl: "", text: "", state: "stop", parent: true
        appendChild: sub(child)
            m.children.Push(child)
        end sub
        removeChild: sub(child)
        end sub
        getChildCount: function()
            return m.children.Count()
        end function
        removeChildrenIndex: sub(count, start)
            m.children.Clear()
        end sub
        observeField: sub(name, handler)
        end sub
        unobserveField: sub(name)
        end sub
        setField: sub(name, value)
            m[name] = value
        end sub
        setFocus: sub(value)
        end sub
        isInFocusChain: function()
            return true
        end function
        getParent: function()
            return m.parent
        end function
        findNode: function(id)
            if m.byId = invalid then m.byId = {}
            if m.byId[id] = invalid then m.byId[id] = FakeNode(id)
            if id = "recentHeader" then m.byId[id].text = "Recently Added"
            if id = "topHeader" then m.byId[id].text = "Top Rated"
            return m.byId[id]
        end function
        callFunc: sub(name, params)
            if name = "notify" then m.notified = params.message
        end sub
    }
end function
`;

function run(files, body) {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-"));
    try {
        // The headless runner has tmp:/ but no cachefs:/ and no SceneGraph.
        const sources = files.map((file) => {
            const copy = path.join(directory, path.basename(file));
            fs.writeFileSync(copy, fs.readFileSync(path.join(staging, file), "utf8")
                .replace(/cachefs:\//g, "tmp:/")
                .replace(/CreateObject\("roSGNode", /g, "FakeNode(")
                .replace(/ReadAsciiFile\(/g, "TestRead(")
                .replace(/^(sub|function) (init|doRun)\(/gm, "$1 $2_" + path.basename(file, ".brs") + "("));
            return copy;
        });
        const main = path.join(directory, "main.brs");
        fs.writeFileSync(main, `${STUBS}${READ}${SUMMARY}${NODES}
sub Main()
    m.family = invalid
    m.savedServer = "server-a"
    m.requests = []
    m.offline = false
    result = {}
${body}
    print "RESULT " + FormatJson(result)
end sub
`);
        const output = execFileSync(process.execPath, [brs, ...sources, main],
            { encoding: "utf8", maxBuffer: 1 << 26 });
        const line = output.split("\n").find((text) => text.startsWith("RESULT "));
        assert.ok(line, `BrightScript printed no result:\n${output}`);
        return JSON.parse(line.slice("RESULT ".length));
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

const STORE = ["source/CatalogGrouping.brs", "source/FamilyMode.brs", "source/CatalogStore.brs"];
const TASK = [...STORE, "components/tasks/CatalogTask.brs"];

const movie = (key, extra = {}) => ({
    kind: "movie", entry_key: key, fingerprint: key, title: key, rating: "G", genres: ["Drama"], ...extra,
});
const LIBRARY = [
    movie("alpha", { community_rating: 9, added_at_ms: 1_700_000_000_001 }),
    movie("bravo", { community_rating: 7, added_at_ms: 1_700_000_000_002, rating: "R" }),
    { kind: "episode", entry_key: "e1", title: "Pilot", show_title: "Show", season: 1, episode: 1 },
    { kind: "track", entry_key: "t1", title: "Song", artist: "Band", album: "First" },
];

const taskTop = `m.top = { baseUrl: "http://tv", authToken: "secret-token", serverFingerprint: "server-a",
        knownThumbprint: "", currentThumbprint: "", savedResult: invalid, result: invalid }`;

test("the saved catalog is shown first and downloaded again only when the library changed", () => {
    const result = run(TASK, `
    m.manifest = "${JSON.stringify(LIBRARY).replace(/"/g, '""')}"
    for each scenario in [{ name: "first", thumbprint: "one" }, { name: "unchanged", thumbprint: "one" }, { name: "changed", thumbprint: "two" }, { name: "offline", thumbprint: "two" }]
        ${taskTop}
        m.thumbprint = scenario.thumbprint
        m.offline = scenario.name = "offline"
        m.requests = []
        doRun_CatalogTask()
        shown = invalid
        if m.top.savedResult <> invalid then shown = m.top.savedResult.thumbprint
        result[scenario.name] = { shown: shown, requests: m.requests, ok: m.top.result.ok, unchanged: m.top.result.unchanged, thumbprint: m.top.result.thumbprint }
        if scenario.name = "unchanged" then result.restored = summary(m.top.savedResult)
        if scenario.name = "first" then result.prepared = summary(m.top.result)
    end for
    file = ReadAsciiFile("tmp:/catalog.json")
    result.saved = Instr(1, file, "alpha") > 0
    result.leaked = Instr(1, file, "secret-token") > 0`);

    assert.deepStrictEqual(result.first, { shown: null, requests: ["manifest"], ok: true, unchanged: null, thumbprint: "one" });
    assert.deepStrictEqual(result.unchanged, { shown: "one", requests: ["thumbprint"], ok: true, unchanged: true, thumbprint: null });
    assert.deepStrictEqual(result.changed, { shown: "one", requests: ["thumbprint", "manifest"], ok: true, unchanged: null, thumbprint: "two" });
    assert.deepStrictEqual(result.offline, { shown: "two", requests: ["thumbprint"], ok: false, unchanged: null, thumbprint: null });
    assert.deepStrictEqual(result.restored, result.prepared, "the restored copy is what was prepared");
    assert.deepStrictEqual([result.saved, result.leaked], [true, false], "the file never holds the access token");
});

test("a saved copy that cannot be trusted is no copy", () => {
    const cases = [
        { label: "intact", change: "", kept: true },
        { label: "missing", change: `DeleteFile("tmp:/catalog.json")` },
        { label: "damaged", change: `WriteAsciiFile("tmp:/catalog.json", Left(text, 80))` },
        { label: "wrong shape", change: `WriteAsciiFile("tmp:/catalog.json", "{""format"":""1""}")` },
        { label: "position out of range", change: `doc = ParseJson(text) : doc.moviesTop = [99] : WriteAsciiFile("tmp:/catalog.json", FormatJson(doc))` },
        { label: "old format", change: `doc = ParseJson(text) : doc.format = 0 : WriteAsciiFile("tmp:/catalog.json", FormatJson(doc))` },
        { label: "other server", server: "server-b" },
        { label: "Kid Mode turned on since", family: { kinds: { movie: true }, genres: {}, movie: 2, tv: 0 } },
        { label: "server forgotten while loading", forgotten: true },
    ];
    for (const { label, change = "", server = "server-a", family, forgotten, kept = false } of cases) {
        const result = run(STORE, `
    ${forgotten ? 'm.savedServer = "none"' : ""}
    bundle = Swarm_CatalogStore_Prepare(${literal(LIBRARY)}, invalid)
    bundle.server = "server-a"
    bundle.family = "off"
    bundle.thumbprint = "one"
    Swarm_CatalogStore_Save(bundle)
    text = TestRead("tmp:/catalog.json")
    ${change.split(" : ").join("\n    ")}
    family = ${family ? literal(family) : "invalid"}
    result.kept = Swarm_CatalogStore_Load("${server}", Swarm_CatalogStore_FamilyKey(family)) <> invalid`);
        assert.strictEqual(result.kept, kept, label);
    }
});

test("sorted views keep ties in library order and put missing values last", () => {
    const scores = [5, null, 8, 5, -2, 8, 0, null, 5, 9, 8];
    const dates = [30, 10, null, 30, 20, 10, 40, null, 30, 20, 10];
    const entries = scores.map((score, i) => movie(`m${i}`, {
        ...(score === null ? {} : { community_rating: score }),
        ...(dates[i] === null ? {} : { added_at_ms: 1_700_000_000_000 + dates[i] }),
    }));
    const result = run(STORE, `
    bundle = Swarm_CatalogStore_Prepare(${literal(entries)}, invalid)
    result.rated = []
    for each e in Swarm_CatalogGrouping_Movies(bundle.entries)
        result.rated.Push(e.entry_key)
    end for
    result.recent = []
    for each e in bundle.recentMovies
        result.recent.Push(e.entry_key)
    end for`);
    // Array.prototype.sort is stable, so ties stay in library order.
    const rank = (score) => (score === null || score < 0 ? -1 : score);
    const order = (keep, key) => entries.map((_, i) => i).filter(keep)
        .sort((a, b) => key(b) - key(a)).map((i) => `m${i}`);
    assert.deepStrictEqual(result.rated, order(() => true, (i) => rank(scores[i])));
    assert.deepStrictEqual(result.recent, order((i) => dates[i] !== null, (i) => dates[i]));
});

const SCREEN = [...STORE, "source/CatalogCards.brs", "source/QuickAccess.brs", "source/Artwork.brs",
    "components/screens/BrowseScreen.brs"];

test("an updated library keeps the viewer on the same title", () => {
    const films = (keys) => keys.map((key, i) => movie(key, { community_rating: 9, added_at_ms: 1000 - i }));
    const before = films(["a", "b", "c", "d", "e", "f", "g", "h", "i"]);
    const after = films(["new1", "new2", "a", "b", "c", "d", "e", "f", "g", "h", "i"]);
    const bundle = (name, entries, thumbprint) => `
    ${name} = Swarm_CatalogStore_Prepare(${literal(entries)}, invalid)
    ${name}.Append({ ok: true, server: "server-a", family: "off", thumbprint: "${thumbprint}" })`;
    const result = run(SCREEN, `
    ${bundle("saved", before, "one")}
    ${bundle("fresh", after, "two")}
    appState = FakeNode("AppState")
    appState.Append({ serverFingerprint: "server-a", serverBaseUrl: "http://tv", authToken: "t", catalogThumbprint: "", catalogCache: invalid, catalogTask: invalid })
    m.top = FakeNode("BrowseScreen")
    m.top.appState = appState
    m.top.screenData = {}
    init_BrowseScreen()
    maybePopulate()
    m.catalogTask.savedResult = saved
    onSavedCatalog()
    result.shown = m.entries.Count()
    ' Down past the genre row to Recently Added, then right to "g".
    m.focusZone = "recent"
    for i = 1 to 6
        moveSideways(1)
    end for
    onScreen = m.itemIndex - m.shelves.recent.first
    m.catalogTask.result = fresh
    onCatalogResult()
    focused = m.shelves[m.focusZone].actions[m.itemIndex].item.entry_key
    result.after = { zone: m.focusZone, title: focused, sameSpot: onScreen = m.itemIndex - m.shelves.recent.first, count: m.entries.Count() }`);
    assert.strictEqual(result.shown, 9);
    assert.deepStrictEqual(result.after, { zone: "recent", title: "g", sameSpot: true, count: 11 });
});
