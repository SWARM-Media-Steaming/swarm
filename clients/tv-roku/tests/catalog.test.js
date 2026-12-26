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
    if m.offline or m.manifestStatus <> 200 then return { ok: false, status: m.manifestStatus, json: invalid }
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

// The pure Registry helpers the screens call, taken from the app itself: the
// rest of Registry is stood in for above.
const registryHelpers = () => fs.readFileSync(path.join(staging, "source/Registry.brs"), "utf8")
    .match(/^function Swarm_Registry_(IndexByEpisode|EpisodeIdentityKey)\(.*?^end function/gms).join("\n");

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
        fs.writeFileSync(main, `${STUBS}${registryHelpers()}
${READ}${SUMMARY}${NODES}
sub Main()
    m.family = invalid
    m.savedServer = "server-a"
    m.requests = []
    m.offline = false
    m.manifestStatus = 200
    result = {}
${body}
    print "RESULT " + FormatJson(result)
end sub
`);
        const output = execFileSync(process.execPath, [brs, ...sources, main],
            // Ordinary runs take a second. Work that grows with genres x titles
            // takes minutes, and would freeze a TV.
            { encoding: "utf8", maxBuffer: 1 << 26, timeout: 45_000 });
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
    { kind: "episode", entry_key: "e1", fingerprint: "e1", title: "Pilot", show_title: "Show", season: 1, episode: 1 },
    { kind: "track", entry_key: "t1", fingerprint: "t1", title: "Song", artist: "Band", album: "First" },
];

const taskTop = `m.top = { baseUrl: "http://tv", authToken: "secret-token", serverFingerprint: "server-a",
        knownThumbprint: "", currentThumbprint: "", savedResult: invalid, result: invalid }`;

test("the saved catalog is shown first and downloaded again only when the library changed", () => {
    const result = run(TASK, `
    m.manifest = "${JSON.stringify(LIBRARY).replace(/"/g, '""')}"
    for each scenario in [{ name: "first", thumbprint: "one" }, { name: "unchanged", thumbprint: "one" }, { name: "changed", thumbprint: "two" }, { name: "offline", thumbprint: "two" }, { name: "unanswered", thumbprint: "three", status: 0 }, { name: "refused", thumbprint: "three", status: 500 }]
        ${taskTop}
        m.thumbprint = scenario.thumbprint
        m.offline = scenario.name = "offline"
        if scenario.status <> invalid then m.manifestStatus = scenario.status
        m.requests = []
        doRun_CatalogTask()
        shown = invalid
        if m.top.savedResult <> invalid then shown = m.top.savedResult.thumbprint
        result[scenario.name] = { shown: shown, requests: m.requests, ok: m.top.result.ok, unchanged: m.top.result.unchanged, thumbprint: m.top.result.thumbprint }
        if not m.top.result.ok then result[scenario.name].keepsaved = m.top.result.keepSaved
        if scenario.name = "unchanged" then result.restored = summary(m.top.savedResult)
        if scenario.name = "first" then result.prepared = summary(m.top.result)
        ' The page has shown the answer.
        Swarm_CatalogStore_Opened()
    end for
    file = ReadAsciiFile("tmp:/catalog.json")
    result.saved = Instr(1, file, "alpha") > 0
    result.leaked = Instr(1, file, "secret-token") > 0`);

    assert.deepStrictEqual(result.first, { shown: null, requests: ["manifest"], ok: true, unchanged: null, thumbprint: "one" });
    assert.deepStrictEqual(result.unchanged, { shown: "one", requests: ["thumbprint"], ok: true, unchanged: true, thumbprint: null });
    assert.deepStrictEqual(result.changed, { shown: "one", requests: ["thumbprint", "manifest"], ok: true, unchanged: null, thumbprint: "two" });
    // Only a server that answered lets the saved library stay on screen.
    const failed = { shown: "two", ok: false, unchanged: null, thumbprint: null };
    assert.deepStrictEqual(result.offline, { ...failed, requests: ["thumbprint"], keepsaved: false });
    assert.deepStrictEqual(result.unanswered, { ...failed, requests: ["thumbprint", "manifest"], keepsaved: false });
    assert.deepStrictEqual(result.refused, { ...failed, requests: ["thumbprint", "manifest"], keepsaved: true });
    assert.deepStrictEqual(result.restored, result.prepared, "the restored copy is what was prepared");
    assert.deepStrictEqual([result.saved, result.leaked], [true, false], "the file never holds the access token");
});

// Each of these crashed the library page, at every launch once it was saved.
test("a malformed manifest entry never reaches the screens or the saved copy", () => {
    const whole = movie("bad", { artwork_etag: "v1" });
    const cases = [
        { label: "not an entry", entry: "bad" },
        { label: "no title", entry: { ...whole, title: undefined } },
        { label: "title of the wrong type", entry: { ...whole, title: 7 } },
        { label: "no entry key", entry: { ...whole, entry_key: undefined } },
        { label: "no fingerprint", entry: { ...whole, fingerprint: null } },
        { label: "no kind", entry: { ...whole, kind: undefined } },
        { label: "artwork tag of the wrong type", entry: { ...whole, artwork_etag: 7 }, drops: "artwork_etag" },
        { label: "scraped title of the wrong type", entry: { ...whole, scraped_title: ["x"] }, drops: "scraped_title" },
        { label: "genre of the wrong type", entry: { ...whole, genres: ["Drama", 7] }, drops: "genres" },
        { label: "date of the wrong type", entry: { ...whole, added_at_ms: "now" }, drops: "added_at_ms" },
        { label: "marker of the wrong type", entry: { ...whole, skip_segments: [{ kind: "intro", end_ms: "1" }] }, drops: "skip_segments" },
        { label: "cast of the wrong type", entry: { ...whole, cast: [{ name: 7 }] }, drops: "cast" },
        { label: "video of the wrong type", entry: { ...whole, video: "1080p" }, intact: true },
    ];
    const results = run(TASK, `
    result.cases = []
    for each manifest in ${literal(cases.map(({ entry }) => JSON.stringify([movie("good"), entry])))}
        DeleteFile("tmp:/catalog.json")
        m.manifest = manifest
        m.thumbprint = "one"
        ${taskTop}
        doRun_CatalogTask()
        fields = []
        if m.top.result.entries.Count() > 1 then fields = m.top.result.entries[1].Keys()
        result.cases.Push({ keys: keysOf(m.top.result.moviesTop), fields: fields, saved: TestRead("tmp:/catalog.json") <> "" })
    end for`).cases;
    cases.forEach(({ label, drops, intact = false }, i) => {
        const { keys, fields, saved } = results[i];
        assert.deepStrictEqual(keys, drops || intact ? ["good", "bad"] : ["good"], label);
        assert.ok(!fields.includes(drops), `${label}: the unusable field is dropped`);
        // Its thumbprint may be the real one, so a gap would look up to date.
        assert.strictEqual(saved, intact, `${label}: kept for the next launch`);
    });
});

test("a saved copy that cannot be trusted is no copy", () => {
    const edit = (change) => `doc = ParseJson(text) : ${change} : WriteAsciiFile("tmp:/catalog.json", FormatJson(doc))`;
    const cases = [
        { label: "intact", change: "", kept: true },
        { label: "missing", change: `DeleteFile("tmp:/catalog.json")` },
        { label: "damaged", change: `WriteAsciiFile("tmp:/catalog.json", Left(text, 80))` },
        { label: "wrong shape", change: `WriteAsciiFile("tmp:/catalog.json", "{""format"":""1""}")` },
        { label: "position out of range", change: edit("doc.moviesTop = [99]") },
        { label: "episode on a movie shelf", change: edit("doc.moviesTop = [2]") },
        { label: "movie in a show", change: edit("doc.showGroups[0].members = [0]") },
        { label: "entry without its fields", change: edit("doc.entries[0] = {}") },
        { label: "entry field of the wrong type", change: edit("doc.entries[0].artwork_etag = 7") },
        { label: "genre without a name", change: edit("doc.movieGenres = [{ count: 1, titles: 1 }]") },
        { label: "genre without its number of titles", change: edit(`doc.movieGenres = [{ genre: "Drama", count: 1 }]`) },
        { label: "old format", change: edit("doc.format = 0") },
        { label: "other server", server: "server-b" },
        { label: "Kid Mode turned on since", family: { kinds: { movie: true }, genres: {}, movie: 2, tv: 0 } },
        { label: "server forgotten while loading", forgotten: true },
    ];
    const { kept } = run(STORE, `
    result.kept = []${cases.map(({ change = "", server = "server-a", family, forgotten }) => `
    m.savedServer = "${forgotten ? "none" : "server-a"}"
    DeleteFile("tmp:/catalog.json")
    bundle = Swarm_CatalogStore_Prepare(${literal(LIBRARY)}, invalid)
    bundle.server = "server-a"
    bundle.family = "off"
    bundle.thumbprint = "one"
    Swarm_CatalogStore_Save(bundle)
    text = TestRead("tmp:/catalog.json")
    ${change.split(" : ").join("\n    ")}
    family = ${family ? literal(family) : "invalid"}
    result.kept.Push(Swarm_CatalogStore_Load("${server}", Swarm_CatalogStore_FamilyKey(family)) <> invalid)`).join("")}`);
    cases.forEach((scenario, i) => assert.strictEqual(kept[i], scenario.kept === true, scenario.label));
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

test("a saved copy that stops the library from opening is not used again", () => {
    // In a stopped launch the app crashes, or the viewer closes it, before the
    // page has shown the server's answer.
    const opened = { saved: true, requests: [], shown: LIBRARY.length };
    const downloaded = { saved: false, requests: ["manifest"], shown: LIBRARY.length };
    const launches = [
        { label: "nothing saved", expected: downloaded },
        { label: "saved copy", expected: opened },
        { label: "stopped", stopped: true, expected: { ...opened, shown: 0 } },
        { label: "after stopping", expected: downloaded },
        { label: "saved again", expected: opened },
        { label: "stopped once an update was saved", stopped: true, thumbprint: "two", expected: { saved: true, requests: ["manifest"], shown: 0 } },
        { label: "saved update", thumbprint: "two", expected: opened },
    ];
    const results = run([...SCREEN, "components/tasks/CatalogTask.brs"], `
    m.manifest = "${JSON.stringify(LIBRARY).replace(/"/g, '""')}"
    result.launches = []
    for each launch in ${literal(launches.map(({ stopped = false, thumbprint = "one" }) => ({ stopped, thumbprint })))}
        m.requests = []
        m.thumbprint = launch.thumbprint
        m.top = FakeNode("BrowseScreen")
        m.top.appState = FakeNode("AppState")
        m.top.appState.Append({ serverFingerprint: "server-a", serverBaseUrl: "http://tv", authToken: "t", catalogThumbprint: launch.thumbprint, catalogCache: invalid, catalogTask: invalid })
        m.top.screenData = {}
        init_BrowseScreen()
        maybePopulate()
        screen = m.top
        m.top = m.catalogTask
        doRun_CatalogTask()
        saved = m.top.savedResult <> invalid
        m.top = screen
        if not launch.stopped
            onSavedCatalog()
            onCatalogResult()
        end if
        result.launches.Push({ saved: saved, requests: m.requests, shown: m.entries.Count() })
    end for`).launches;
    launches.forEach(({ label, expected }, i) => assert.deepStrictEqual(results[i], expected, label));
});

test("genre shelves need six titles, and thousands of rare genres do not slow the page", () => {
    const films = (count, genres, extra) => Array.from({ length: count }, () => ({ genres, ...extra }));
    const library = [
        ...films(6, ["Drama"]),
        ...films(5, ["Five and an extra"]), ...films(1, ["Five and an extra"], { extra_type: "trailer" }),
        ...films(3, ["Listed twice", "Listed twice"]),
        ...films(3, ["Spelling"]), ...films(3, ["spelling"]),
        ...Array.from({ length: 6 }, (_, i) => ({ kind: "episode", show_title: `Show ${i}`, season: 1, episode: 1, genres: ["Crime"] })),
        ...Array.from({ length: 8 }, (_, i) => ({ kind: "episode", show_title: "Long show", season: 1, episode: i + 1, genres: ["One show"] })),
        ...Array.from({ length: 60 }, (_, i) => ({
            genres: Array.from({ length: 100 }, (_, j) => `rare ${String(i * 100 + j).padStart(4, "0")}`),
        })),
    ].map((entry, i) => movie(`m${i}`, entry));
    const result = run(SCREEN, `
    bundle = Swarm_CatalogStore_Prepare(${literal(library)}, invalid)
    m.top = FakeNode("BrowseScreen")
    m.top.appState = FakeNode("AppState")
    m.top.appState.Append({ serverBaseUrl: "http://tv", authToken: "t" })
    m.appState = m.top.appState
    init_BrowseScreen()
    useCatalogBundle(bundle)
    for each name in ["movies", "shows"]
        selectTab(name)
        result[name] = []
        for each id in m.extraOrder
            result[name].Push(m.shelves[id].header.text)
        end for
    end for`);
    assert.deepStrictEqual(result, { movies: ["Drama"], shows: ["Crime"] });
});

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
