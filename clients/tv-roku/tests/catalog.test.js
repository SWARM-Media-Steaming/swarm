// Runs the real catalog code (saved copy, CatalogTask, BrowseScreen update and
// sorts) headlessly from the transpiled build. `npm test` builds first. Only
// the platform is stood in for: the server, registry and SceneGraph nodes.
const assert = require("node:assert");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { Interpreter, AA, Node, fromJson } = require("./brs_eval");
const { FAKE_LIBRARY } = require("./fake_library");
const { buildChildren } = require("./player_harness");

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
    if m.watch = invalid then return {}
    return m.watch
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
    views.movieGenreShelves = bundle.movieGenreShelves
    views.showGenreShelves = bundle.showGenreShelves
    return views
end function
`;

// SceneGraph nodes, as far as BrowseScreen uses them.
const NODES = `
function FakeNode(kind)
    node = {
        kind: kind, children: [], translation: [0, 0], first: invalid, entryUrl: "", text: "", state: "stop", parent: true, isFocused: false
        getScene: function()
            return {}
        end function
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
        findNode: function(id)
            if m.byId = invalid then m.byId = {}
            if m.byId[id] = invalid then m.byId[id] = FakeNode(id)
            return m.byId[id]
        end function
        callFunc: sub(name, params)
            if name = "notify" then m.notified = params.message
            if name = "pushScreen" then m.pushed = params
        end sub
    }
    if kind = "PosterTile"
        if m.tiles = invalid then m.tiles = []
        m.tiles.Push(node)
    end if
    return node
end function
`;

// The pure Registry helpers the screens call, taken from the app itself: the
// rest of Registry is stood in for above.
const registryHelpers = () => fs.readFileSync(path.join(staging, "source/Registry.brs"), "utf8")
    .match(/^function Swarm_Registry_(IndexByEpisode|EpisodeIdentityKey)\(.*?^end function/gms).join("\n");

function run(files, body, helpers = "") {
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
${READ}${SUMMARY}${NODES}${files.some((file) => file.endsWith("MediaLibrary.brs")) ? FAKE_LIBRARY : ""}${helpers}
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
        knownThumbprint: "", currentThumbprint: "", firstLoad: false, savedResult: invalid, result: invalid }`;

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
        result[scenario.name] = { firstLoad: m.top.firstLoad, shown: shown, requests: m.requests, ok: m.top.result.ok, unchanged: m.top.result.unchanged, thumbprint: m.top.result.thumbprint }
        if not m.top.result.ok then result[scenario.name].keepsaved = m.top.result.keepSaved
        if scenario.name = "unchanged" then result.restored = summary(Swarm_CatalogStore_Unpack(m.top.savedResult))
        if scenario.name = "first" then result.prepared = summary(Swarm_CatalogStore_Unpack(m.top.result))
        ' The page has shown the answer.
        Swarm_CatalogStore_Opened()
    end for
    file = ReadAsciiFile("tmp:/catalog.json")
    result.saved = Instr(1, file, "alpha") > 0
    result.leaked = Instr(1, file, "secret-token") > 0`);

    assert.deepStrictEqual(result.first, { firstLoad: true, shown: null, requests: ["manifest"], ok: true, unchanged: null, thumbprint: "one" });
    assert.deepStrictEqual(result.unchanged, { firstLoad: false, shown: "one", requests: ["thumbprint"], ok: true, unchanged: true, thumbprint: null });
    assert.deepStrictEqual(result.changed, { firstLoad: false, shown: "one", requests: ["thumbprint", "manifest"], ok: true, unchanged: null, thumbprint: "two" });
    // Only a server that answered lets the saved library stay on screen.
    const failed = { firstLoad: false, shown: "two", ok: false, unchanged: null, thumbprint: null };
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
        result.cases.Push({ keys: keysOf(Swarm_CatalogStore_Unpack(m.top.result).moviesTop), fields: fields, saved: TestRead("tmp:/catalog.json") <> "" })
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
    "components/tasks/SearchTask.brs", "components/app/MediaLibrary.brs", "source/Theme.brs", "components/screens/BrowseScreen.brs"];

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
        m.top.appState.Append({ serverFingerprint: "server-a", serverBaseUrl: "http://tv", authToken: "t", catalogThumbprint: launch.thumbprint, mediaLibrary: FakeLibrary(), catalogTask: invalid })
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
        result.launches.Push({ saved: saved, requests: m.requests, shown: m.entryCount })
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
    bundle.Append({ server: "server-a", family: "off", thumbprint: "one" })
    m.top.appState.Append({ serverFingerprint: "server-a", serverBaseUrl: "http://tv", authToken: "t", mediaLibrary: FakeLibrary(bundle) })
    m.appState = m.top.appState
    init_BrowseScreen()
    useCatalog()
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
    appState.Append({ serverFingerprint: "server-a", serverBaseUrl: "http://tv", authToken: "t", catalogThumbprint: "", mediaLibrary: FakeLibrary(), catalogTask: invalid })
    m.top = FakeNode("BrowseScreen")
    m.top.appState = appState
    m.top.screenData = {}
    init_BrowseScreen()
    maybePopulate()
    m.catalogTask.savedResult = Swarm_CatalogStore_Pack(saved)
    onSavedCatalog()
    result.shown = m.entryCount
    ' Down past the genre row to Recently Added, then right to "g".
    m.focusZone = "recent"
    for i = 1 to 6
        moveSideways(1)
    end for
    onScreen = m.itemIndex - m.shelves.recent.first
    m.catalogTask.result = Swarm_CatalogStore_Pack(fresh)
    onCatalogResult()
    focused = m.shelves[m.focusZone].actions[m.itemIndex].item.entry_key
    result.after = { zone: m.focusZone, title: focused, sameSpot: onScreen = m.itemIndex - m.shelves.recent.first, count: m.entryCount }`);
    assert.strictEqual(result.shown, 9);
    assert.deepStrictEqual(result.after, { zone: "recent", title: "g", sameSpot: true, count: 11 });
});

// Mounts the library page, as MainScene does, with a bundle already cached.
const MOUNT = `
sub mount(bundle, screenData)
    appState = FakeNode("AppState")
    appState.Append({ serverFingerprint: "server-a", serverBaseUrl: "http://tv", authToken: "t", catalogThumbprint: "", mediaLibrary: FakeLibrary(bundle), catalogTask: invalid, catalogUnverified: false })
    m.top = FakeNode("BrowseScreen")
    m.top.appState = appState
    m.top.screenData = screenData
    init_BrowseScreen()
    maybePopulate()
end sub
sub press(keys)
    for each key in keys
        onKeyEvent(key, true)
    end for
end sub
function shelves()
    shown = []
    for each id in orderedShelfIds()
        titles = []
        for each action in m.shelves[id].actions
            if action.grid <> invalid
                titles.Push("Browse All")
            else if action.item.entry_key <> invalid
                titles.Push(action.item.entry_key)
            else if action.item.artist <> invalid
                titles.Push(action.item.artist)
            else
                titles.Push(action.item.title)
            end if
        end for
        shown.Push([m.shelves[id].header.text, titles])
    end for
    return shown
end function
sub runSearch(query)
    m.searchDialog = { text: query }
    onSearchButton()
end sub
sub answerSearch(task)
    screen = m.top
    m.top = task
    doRun_SearchTask()
    m.top = screen
    onSearchResult()
end sub
`;

const id = (prefix, i) => `${prefix}${String(i).padStart(2, "0")}`;
const many = (count, make) => Array.from({ length: count }, (_, i) => make(i));
// Best rated first, by index. Rating, date and library order all differ, so a
// shelf listed in the wrong one is noticed.
const scatter = (count, step, make) => many(count, (i) => {
    const rank = (i * step) % count;
    return { ...make(rank), community_rating: 9 - rank / 100, added_at_ms: 1000 + ((rank * step + 3) % count) };
});
const PAGE = [
    ...scatter(30, 7, (i) => (i < 24
        ? movie(id("d", i), { artwork_etag: "a" })
        : movie(id("c", i - 24), { genres: ["Comedy"], artwork_etag: "a" }))),
    ...scatter(7, 3, (i) => ({
        kind: "episode", entry_key: id("e", i), fingerprint: id("e", i), title: "Pilot", show_title: id("Show ", i),
        season: 1, episode: 1, genres: ["Crime"],
    })),
    ...scatter(5, 2, (i) => ({ kind: "track", entry_key: id("t", i), fingerprint: id("t", i), title: "Song", artist: id("Band ", i), album: "A" })),
];
const newest = (kind, name) => PAGE.filter((e) => e.kind === kind)
    .sort((a, b) => b.added_at_ms - a.added_at_ms).map((e) => e[name]);
const prepared = `bundle = Swarm_CatalogStore_Prepare(${literal(PAGE)}, invalid)
    bundle.Append({ ok: true, server: "server-a", family: "off", thumbprint: "one" })`;
const range = (prefix, count) => many(count, (i) => id(prefix, i));

test("shelves hold the same titles in the same order for each tab, its genres and search", () => {
    const result = run(SCREEN, `
    ${prepared}
    mount(bundle, {})
    result.movies = shelves()
    selectTab("shows")
    result.shows = shelves()
    selectTab("music")
    result.music = shelves()
    runSearch("comedy-free d0")
    older = m.searchTask
    runSearch("d0")
    newer = m.searchTask
    result.waiting = shelves()
    press(["down"])
    answerSearch(newer)
    result.found = shelves()
    ' The older search answers late: its task is run and delivered again.
    m.searchTask = older
    older.matches = { movie: [], episode: [], track: [] }
    answerSearch(older)
    result.afterlate = shelves()
    clearSearch()
    result.cleared = shelves()`, MOUNT);
    const movies = [
        ["Recently Added", [...newest("movie", "entry_key").slice(0, 20), "Browse All"]],
        ["Top Rated", [...range("d", 20), "Browse All"]],
        ["Drama", [...range("d", 20), "Browse All"]],
        ["Comedy", range("c", 6)],
    ];
    const shows = range("Show ", 7);
    assert.deepStrictEqual(result.movies, movies);
    assert.deepStrictEqual(result.shows, [["Recently Added", newest("episode", "show_title")], ["Top Rated", shows], ["Crime", shows]]);
    assert.deepStrictEqual(result.music, [["Recently Added", newest("track", "artist")], ["Top Rated", range("Band ", 5)]]);
    assert.deepStrictEqual(result.waiting, []);
    assert.deepStrictEqual(result.found, [["Top Rated", range("d", 10)], ["Drama", range("d", 10)]]);
    assert.deepStrictEqual(result.afterlate, result.found, "an older search never replaces a newer one");
    assert.deepStrictEqual(result.cleared, result.music);
});

test("a key press writes focus to at most two tiles, and returning to a tab builds none", () => {
    const result = run(SCREEN, `
    ${prepared}
    mount(bundle, {})
    result.most = 0
    for each key in ["down", "down", "right", "right", "right", "right", "right", "right", "right", "down", "right", "down", "down", "left", "up"]
        ' Mark every tile: writing the same value again still loses the mark.
        before = []
        for each tile in m.tiles
            before.Push(tile.isFocused)
            tile.isFocused = "unwritten"
        end for
        press([key])
        written = 0
        for i = 0 to before.Count() - 1
            if type(m.tiles[i].isFocused) = "String" or type(m.tiles[i].isFocused) = "roString"
                m.tiles[i].isFocused = before[i]
            else
                written = written + 1
            end if
        end for
        if written > result.most then result.most = written
    end for
    ' Leave Recently Added scrolled to the right, then go to Shows and back.
    press(["back", "down", "down"])
    for i = 1 to 9
        press(["right"])
    end for
    first = m.shelves.recent.first
    row = m.shelves.recent.row.translation[0]
    press(["back", "right", "OK", "left", "OK"])
    built = m.tiles.Count()
    press(["right", "OK", "left", "OK"])
    result.built = m.tiles.Count() - built
    result.restored = [m.shelves.recent.first = first, m.shelves.recent.row.translation[0] = row, first > 0]
    focused = 0
    for each tile in m.tiles
        if tile.isFocused then focused = focused + 1
    end for
    result.focusedontopbar = focused`, MOUNT);
    assert.deepStrictEqual(result, { most: 2, built: 0, restored: [true, true, true], focusedontopbar: 0 });
});

test("the last tile of a long shelf opens all of its titles", () => {
    const shelf = (kind) => many(25, (i) => (kind === "movie" ? movie(id("m", i), { genres: [] }) : {
        kind: "episode", entry_key: id("e", i), fingerprint: id("e", i), title: "Pilot",
        show_title: id("Show ", i), season: 1, episode: 1, added_at: i, genres: [],
    }));
    const { seen } = run(SCREEN, `
    result.seen = []${["movie", "episode"].map((kind) => `
    bundle = Swarm_CatalogStore_Prepare(${literal(shelf(kind))}, invalid)
    bundle.Append({ ok: true, server: "server-a", family: "off", thumbprint: "${kind}" })
    mount(bundle, {})
    press([${kind === "movie" ? "" : `"right", "OK", `}"down"])
    for i = 1 to 25
        press(["right"])
    end for
    onBrowseAll = m.focused.placeholderType
    press(["OK"])
    pushed = m.top.appState.pushed
    result.seen.Push([onBrowseAll, pushed.screen, pushed.data.kind])`).join("")}`, MOUNT);
    assert.deepStrictEqual(seen, [["Browse All", "browseAll", "movie"], ["Browse All", "browseAll", "show"]]);
});

test("the focused genre button is on screen along the row and after coming back to it", () => {
    const genres = many(12, (i) => movie(id("g", i), { genres: [id("Genre ", i)] }));
    const changes = [
        { label: "moved along the row", change: "" },
        { label: "moved back", change: `press(["left", "left", "left", "left", "left", "left", "left"])`, genre: "Genre 01" },
        { label: "returned from its titles", change: `press(["OK"]) : mount(bundle, m.top.appState.screenData)` },
        { label: "another tab and back", change: `press(["back", "right", "OK", "left", "OK", "down"])` },
        { label: "library updated", change: "useCatalog(focusSpot())" },
    ];
    const { seen } = run(SCREEN, `
    bundle = Swarm_CatalogStore_Prepare(${literal(genres)}, invalid)
    bundle.Append({ ok: true, server: "server-a", family: "off", thumbprint: "one" })
    result.seen = []${changes.map(({ change }) => `
    mount(bundle, {})
    press(["down", "right", "right", "right", "right", "right", "right", "right", "right"])
    ${change.split(" : ").join("\n    ")}
    focused = []
    for each chip in m.genreChips
        left = m.genreRow.translation[0] + chip.translation[0]
        if chip.isFocused then focused.Push([chip.text, left >= 43 and left + chip.buttonWidth <= 1237])
    end for
    result.seen.Push(focused)`).join("")}`, MOUNT);
    changes.forEach(({ label, genre = "Genre 08" }, i) => assert.deepStrictEqual(seen[i], [[genre, true]], label));
});

test("Back from a search result goes up to Search, then to the library, and only then out", () => {
    const result = run(SCREEN, `
    ${prepared}
    mount(bundle, {})
    result.seen = []
    for each change in ["shown", "returned", "updated"]
        mount(bundle, {})
        runSearch("d0")
        answerSearch(m.searchTask)
        press(["down", "right"])
        if change = "returned"
            press(["OK"])
            mount(bundle, m.top.appState.screenData)
        else if change = "updated"
            useCatalog(focusSpot())
        end if
        m.top.appState.notified = invalid
        m.top.appState.left = false
        m.top.appState.callFunc = sub(name, params)
            if name = "popScreen" then m.left = true
        end sub
        press(["back"])
        if m.searchTask <> invalid then answerSearch(m.searchTask)
        result.seen.Push([change, m.top.appState.left, m.focusZone, m.topIndex])
        press(["back"])
        result.seen.Push([m.top.appState.left, m.searchQuery, m.topIndex])
        press(["back"])
        result.seen.Push(m.top.appState.left)
    end for`, MOUNT);
    assert.deepStrictEqual(result.seen, ["shown", "returned", "updated"].flatMap((change) => [
        [change, false, "topbar", 0],
        [false, "", 1],
        true,
    ]));
});

test("Ask Buzz: every answer can be reached, and the pick can be played", () => {
    const interp = new Interpreter();
    const tasks = [];
    const calls = [];
    interp.nodeFactory = (type) => {
        const node = new Node(interp, type);
        if (type === "BuzzTask") tasks.push(node);
        return node;
    };
    interp.invokeHandler = (handler) => interp.callByName(handler, [], m);
    interp.onCallFunc = (node, name, args) => {
        if (name === "libraryEntry") return fromJson({ entry_key: args[0].get("key") });
        calls.push([name, args[0] && args[0].get("screen")]);
        return null;
    };
    interp.loadFile("components/screens/BuzzScreen.bs");
    const top = new Node(interp, "BuzzScreen");
    buildChildren(interp, top, "BuzzScreen");
    const m = new AA();
    m.set("top", top);
    interp.callByName("init", [], m);
    const appState = new Node(interp, "AppState");
    appState.fields.set("serverBaseUrl", "http://den");
    appState.fields.set("authToken", "token");
    appState.fields.set("mediaLibrary", new Node(interp, "MediaLibrary"));
    top.fields.set("appState", appState);
    interp.callByName("onAppStateSet", [], m);

    const press = (...keys) => keys.forEach((key) => interp.callByName("onKeyEvent", [key, true], m));
    const lit = () => m.get("buttons").filter((button) => button.getField("isFocused")).map((button) => button.getField("text"));
    const answer = (response) => {
        m.set("buzzTask", tasks.at(-1));
        tasks.at(-1).fields.set("buzzResult", fromJson({ ok: true, response: { sessionId: "s", choices: [], actions: [], reasons: [], ...response } }));
        interp.callByName("onBuzzResult", [], m);
    };
    const asked = () => ["action", "value", "mediaId"].map((name) => tasks.at(-1).getField(name) || "");

    assert.deepEqual(lit(), ["Find Me Something"]);
    press("OK");
    assert.deepEqual(asked(), ["start", "find_me_something", ""]);
    answer({ buzzText: "What kind of night is this?", choices: ["Funny", "Weird", "Action", "Scary", "You decide"].map((label) => ({ id: label.toLowerCase(), label })) });
    // Three on the first line and two on the second.
    for (const [keys, label] of [
        [["right", "right", "right"], "Action"], [["down"], "You decide"], [["right"], "You decide"], [["down"], "You decide"],
        [["left"], "Scary"], [["left"], "Scary"], [["up"], "Funny"], [["up"], "Funny"], [["right", "down"], "You decide"],
    ]) {
        press(...keys);
        assert.deepEqual(lit(), [label], keys.join(" "));
    }
    press("OK");
    assert.deepEqual(asked(), ["answer", "you decide", ""]);
    answer({ buzzText: "I think I've got one.", title: "Spring", mediaId: "spring", reasons: ["Short"], actions: ["play", "try_again", "not_interested"] });
    press("right", "right");
    assert.deepEqual(lit(), ["NOT INTERESTED"]);
    press("left", "OK");
    assert.deepEqual(asked(), ["try_again", "", "spring"]);
    press("left", "OK");
    assert.deepEqual(asked(), ["play", "", "spring"]);
    assert.deepEqual(calls, [["pushScreen", "player"]]);
});

test("watching something updates Continue Watching on the way back", () => {
    const result = run(SCREEN, `
    ${prepared}
    mount(bundle, {})
    result.before = shelves()[0][0]
    ' The second title in Top Rated.
    press(["down", "down", "down", "right", "OK"])
    saved = m.top.appState.screenData
    m.watch = { d01: { positionSecs: 60, durationSecs: 600, watched: false, updatedAt: 5 } }
    mount(bundle, saved)
    result.after = shelves()[0]
    result.focus = m.shelves[m.focusZone].actions[m.itemIndex].item.entry_key`, MOUNT);
    assert.deepStrictEqual(result, { before: "Recently Added", after: ["Continue Watching", ["d01"]], focus: "d01" });
});

test("artwork loads a few tiles past the screen, a limited number at a time", () => {
    const result = run(SCREEN, `
    ${prepared}
    mount(bundle, {})
    result.most = 0
    while m.artworkLoading.Count() > 0
        if m.artworkLoading.Count() > result.most then result.most = m.artworkLoading.Count()
        m.artworkLoading[0].artworkFetched = true
        onArtworkFetched()
    end while
    result.loaded = []
    for each id in orderedShelfIds()
        count = 0
        for each tile in m.shelves[id].tiles
            if tile.entryUrl <> "" then count = count + 1
        end for
        result.loaded.Push(count)
    end for`, MOUNT);
    // Seven cards show, the last partly; three more load ahead. Comedy has six.
    assert.deepStrictEqual(result, { most: 6, loaded: [10, 10, 10, 6] });
});

// What the screens ask MediaLibrary for, one title or page at a time.
const LIBRARY_FILES = [...STORE, "source/CatalogCards.brs", "source/QuickAccess.brs", "source/Artwork.brs",
    "components/app/MediaLibrary.brs"];
const episode = (key, show, season, number, extra = {}) => ({
    kind: "episode", entry_key: key, fingerprint: key, title: key, show_title: show, season, episode: number, ...extra,
});
const ANSWERS = [
    movie("seed", { year: 2000, genres: ["Drama", "Crime"] }),
    movie("the zulu", { year: 2001, genres: ["Drama"], community_rating: 5 }),
    movie("both", { year: 1980, genres: ["Crime", "Drama"] }),
    movie("near", { year: 2000, genres: ["Drama"], community_rating: 5 }),
    movie("other", { year: 2000, genres: ["Comedy"], community_rating: 10 }),
    movie("tied b", { genres: [] }),
    movie("tied a", { genres: [] }),
    movie("making of", { extra_type: "featurette", parent_entry_key: "seed" }),
    movie("cut", { extra_type: "deletedScene", parent_entry_key: "seed" }),
    episode("s2e1", "Wire", 2, 1),
    episode("s1e2", "Wire", 1, 2, { genres: ["Crime"] }),
    episode("special", "Wire", 0, 1),
    episode("s1e1", "Wire", 1, 1),
    episode("p1", "Port", 1, 1, { title: "Harbour wire", genres: ["Drama"] }),
    episode("p2", "Port", 1, 2),
    movie("other cut", { extra_type: "featurette", parent_entry_key: "other" }),
    movie("well rated", { genres: [], community_rating: 3 }),
    movie("year off", { genres: [], year: 1995 }),
];
const ANSWERING = `
    bundle = Swarm_CatalogStore_Prepare(${literal(ANSWERS)}, invalid)
    bundle.Append({ server: "server-a", family: "off", thumbprint: "one" })
    library = FakeLibrary(bundle)`;

test("extras, the next episode and suggestions are answered one title at a time", () => {
    const result = run(LIBRARY_FILES, `${ANSWERING}
    result.extras = keysOf(library.callFunc("libraryExtras", { key: "seed" }))
    result.next = {}
    for each e in bundle.entries
        if e.kind = "episode"
            found = library.callFunc("libraryNextEpisode", { entry: e })
            result.next[e.entry_key] = ""
            if found <> invalid then result.next[e.entry_key] = found.entry_key
        end if
    end for
    result.suggested = {}
    for each e in [bundle.entries[0], bundle.entries[10]]
        answer = { done: false }
        while not answer.done
            answer = library.callFunc("librarySuggest", { entry: e })
        end while
        result.suggested[e.entry_key] = keysOf(answer.items)
    end for`);
    assert.deepStrictEqual(result.extras, ["making of", "cut"]);
    // The end of a season goes on to the next one; the end of a show, and a
    // special, have no next.
    assert.deepStrictEqual(result.next, { s1e1: "s1e2", s1e2: "s2e1", s2e1: "", special: "", p1: "p2", p2: "" });
    // Shared genres first, then the same kind and a near year, rating, title.
    // A show stands as its first episode, the show being watched is left out,
    // and ten are kept.
    assert.deepStrictEqual(result.suggested, {
        seed: ["both", "near", "the zulu", "p1", "other", "year off", "well rated", "tied a", "tied b", "s1e1"],
        s1e2: ["both", "seed", "p1", "other", "near", "the zulu", "well rated", "tied a", "tied b", "year off"],
    });
});

test("Browse All is answered a page at a time, with a genre and with a search", () => {
    const cases = [
        { label: "genre", data: { kind: "movie", genre: "Drama" }, first: 0, total: 4, titles: ["both", "near", "seed", "the zulu"] },
        { label: "second page", data: { kind: "movie", genre: "Drama" }, first: 2, total: 4, titles: ["seed", "the zulu"] },
        { label: "search", data: { kind: "movie", query: "tied" }, first: 0, total: 2, titles: ["tied a", "tied b"] },
        { label: "genre of shows", data: { kind: "show", genre: "Crime" }, first: 0, total: 1, titles: ["Wire"], opens: ["s2e1", "s1e2", "special", "s1e1"] },
        { label: "search of shows", data: { kind: "show", query: "wire" }, first: 0, total: 2, titles: ["Port", "Wire"], opens: ["p1"] },
        { label: "search and genre", data: { kind: "show", query: "wire", genre: "Crime" }, first: 0, total: 1, titles: ["Wire"], opens: ["s1e2"] },
    ];
    const { seen } = run(LIBRARY_FILES, `${ANSWERING}
    result.seen = []
    for each wanted in ${literal(cases.map(({ data, first }) => ({ data, first })))}
        page = library.callFunc("libraryGrid", { data: wanted.data, first: wanted.first, count: 10 })
        titles = []
        for each card in page.cards
            titles.Push(card.title)
        end for
        opens = invalid
        if wanted.data.kind = "show" then opens = keysOf(library.callFunc("libraryGroup", page.cards[0].ref).episodes)
        result.seen.Push({ total: page.total, titles: titles, opens: opens })
    end for`);
    cases.forEach(({ label, total, titles, opens = null }, i) => assert.deepStrictEqual(seen[i], { total, titles, opens }, label));
});

test("Browse All previews the title in focus after a newer library arrives", () => {
    const names = Array.from({ length: 20 }, (_, i) => `Title ${i + 10}`);
    const make = {
        movie: (name) => movie(name),
        show: (name) => episode(name, name, 1, 1),
    };
    const before = Object.values(make).flatMap((one) => names.map(one));
    const after = [...Object.values(make).map((one) => one("A new title")), ...before];
    const { seen } = run([...LIBRARY_FILES, "components/screens/BrowseAllScreen.brs"], `
    result.seen = []
    for each kind in ["movie", "show"]
        bundle = Swarm_CatalogStore_Prepare(${literal(before)}, invalid)
        newer = Swarm_CatalogStore_Prepare(${literal(after)}, invalid)
        newer.Append({ ok: true, server: "server-a", family: "off", thumbprint: "two" })
        m.top = FakeNode("BrowseAllScreen")
        m.top.appState = FakeNode("AppState")
        m.top.appState.Append({ serverBaseUrl: "http://tv", authToken: "t", mediaLibrary: FakeLibrary(bundle) })
        m.top.screenData = { kind: kind, title: "Top Rated" }
        init_BrowseAllScreen()
        m.gridTotal = invalid
        loadBrowseGrid()
        for each key in ["right", "right", "update", "down", "up", "left"]
            if key = "update"
                m.top.appState.mediaLibrary.callFunc("libraryAdopt", { task: { result: Swarm_CatalogStore_Pack(newer) }, source: "result", server: "server-a", family: "off" })
            else
                onKeyEvent(key, true)
            end if
            focused = ""
            for each tile in m.top.findNode("browseGridTiles").children
                if tile.isFocused then focused = tile.placeholderTitle
            end for
            result.seen.Push({ label: kind + " after " + key, focused: focused, previewed: m.top.appState.browsePreviewRequest.entry.title })
        end for
    end for`);
    // The newer library has moved every title along by one.
    assert.deepStrictEqual(seen.slice(0, 6).map(({ focused }) => focused),
        ["Title 11", "Title 12", "Title 12", "Title 16", "Title 11", "Title 10"]);
    for (const { label, focused, previewed } of seen) assert.strictEqual(previewed, focused, label);
});

// The real preview widget and its timers, through brs_eval.js. Only the server
// and the video player are stood in for.
function openPreview({ autoplay = true } = {}) {
    const interp = new Interpreter();
    interp.objectFactory = (kind) => (kind === "roDeviceInfo" ? { brsMethods: { isautoplayenabled: () => autoplay } } : null);
    const m = new AA();
    const tasks = [];
    interp.invokeHandler = (handler) => interp.callByName(handler, [], m);
    interp.nodeFactory = (type) => {
        const node = new Node(interp, type);
        if (type === "PlaybackTask") tasks.push(node);
        return node;
    };
    interp.defineNative("Swarm.Theme.RoundCorners", () => null);
    interp.defineNative("Swarm.Http.SecureMedia", () => null);
    interp.loadFile("components/widgets/BrowsePreview.bs");
    const top = new Node(interp, "BrowsePreview");
    top.fields.set("visible", false);
    buildChildren(interp, top, "BrowsePreview", "widgets");
    m.set("top", top);
    interp.callByName("init", [], m);
    const appState = interp.nodeFactory("AppState");
    appState.fields.set("serverBaseUrl", "http://tv");
    appState.fields.set("authToken", "t");
    top.fields.set("appState", appState);
    interp.callByName("bindPreviewRequests", [], m);

    const video = top.findNode("previewVideo");
    const running = (id) => top.findNode(id).written("control").at(-1) === "start";
    const fire = (id) => {
        assert.ok(running(id), `${id} is running`);
        top.findNode(id).platformSet("fire", true);
    };
    return {
        interp, video, running, fire,
        focus: (key, place) => appState.platformSet("browsePreviewRequest",
            fromJson({ entry: { entry_key: key }, focusKey: key, bounds: [60, 100, 180, 270, 1237, 60], ...place })),
        play: (sessionId) => {
            fire("previewWarmup");
            tasks.at(-1).platformSet("negotiateResult", fromJson({ ok: true, sessionId, path: "/hls" }));
            fire("previewExpand");
            video.platformSet("state", "playing");
        },
        shown: () => ({ preview: top.getField("visible"), video: video.getField("visible"), madeRoom: Boolean(top.getField("presentation")) }),
        released: () => tasks.filter((task) => task.getField("operation") === "stop").map((task) => task.getField("sessionIdToStop")),
    };
}

test("a preview that has played gives way to the title's artwork, once per focus", () => {
    const shelf = { shelfId: "recentMovies", shelfIndex: 0 };
    const cases = [
        { label: "30 seconds on a shelf", place: shelf, end: (preview) => preview.fire("previewLimit") },
        { label: "30 seconds in a grid", place: { alignment: "start" }, end: (preview) => preview.fire("previewLimit") },
        { label: "stream over sooner", place: shelf, end: (preview) => preview.video.platformSet("state", "finished") },
    ];
    for (const { label, place, end } of cases) {
        const preview = openPreview();
        const playing = { preview: true, video: true, madeRoom: place === shelf };
        const artwork = { preview: false, video: false, madeRoom: false };
        preview.focus("first", place);
        preview.play("session-1");
        assert.deepStrictEqual(preview.shown(), playing, `${label}: playing`);
        end(preview);
        assert.deepStrictEqual(preview.shown(), artwork, `${label}: ended`);
        assert.strictEqual(preview.video.getField("control"), "stop", label);
        assert.deepStrictEqual(preview.released(), ["session-1"], label);
        // An updated library asks again for the card still in focus.
        preview.focus("first", place);
        assert.strictEqual(preview.running("previewWarmup"), false, `${label}: does not play again`);
        preview.focus("second", place);
        preview.play("session-2");
        assert.deepStrictEqual(preview.shown(), playing, `${label}: the next card plays`);
        assert.deepStrictEqual(preview.interp.warnings, [], label);
    }
});

test("no preview starts while autoplay is off on the Roku", () => {
    const preview = openPreview({ autoplay: false });
    preview.focus("first", { shelfId: "recentMovies", shelfIndex: 0 });
    assert.strictEqual(preview.running("previewWarmup"), false);
});

test("a picture that fails is asked for again, three times, and one of another shape is cropped", () => {
    const cases = [
        { label: "there at once", answers: ["ready"], shown: true, delays: [], size: [320, 480] },
        { label: "server busy, then there", answers: ["failed", "failed", "ready"], shown: true, delays: [0.7, 1.4], size: [320, 320], cropped: true },
        { label: "never there", answers: ["failed", "failed", "failed", "failed"], shown: false, delays: [0.7, 1.4, 2.1], size: [0, 0] },
    ];
    for (const { label, answers, shown, delays, size, cropped = false } of cases) {
        const interp = new Interpreter();
        const m = new AA();
        const asked = [];
        interp.invokeHandler = (handler) => interp.callByName(handler, [], m);
        interp.nodeFactory = (type) => new Node(interp, type);
        interp.defineNative("Swarm.Theme.ShapeEffect", () => new AA());
        interp.defineNative("Swarm.Http.ShowPicture", (poster, address, token) => {
            asked.push([address, token]);
            poster.setField("uri", address);
        });
        interp.loadFile("components/widgets/ArtworkImage.bs");
        const top = new Node(interp, "ArtworkImage");
        for (const [name, value] of Object.entries({ imageWidth: 173, imageHeight: 260, cornerRadius: 8, cornerColor: "0x101828FF", placeholderType: "Movie", placeholderTitle: "Spring", authToken: "t", url: "http://tv/art?v=1" })) top.fields.set(name, value);
        buildChildren(interp, top, "ArtworkImage", "widgets");
        m.set("top", top);
        interp.callByName("init", [], m);
        interp.callByName("onUrlChanged", [], m);
        const picture = top.findNode("picture");
        picture.fields.set("bitmapWidth", size[0]);
        picture.fields.set("bitmapHeight", size[1]);
        const timer = top.findNode("retryTimer");
        const waited = [];
        answers.forEach((status, attempt) => {
            picture.platformSet("loadStatus", status);
            assert.strictEqual(top.getField("fetched"), true, `${label}: the next card may load`);
            if (attempt === answers.length - 1) return;
            waited.push(Number(timer.getField("duration").toFixed(1)));
            assert.deepStrictEqual([top.getField("failed"), picture.getField("visible")], [false, false], `${label}: placeholder while waiting`);
            timer.platformSet("fire", true);
        });
        assert.deepStrictEqual(waited, delays, label);
        assert.deepStrictEqual([top.getField("ready"), top.getField("failed"), picture.getField("visible")], [shown, !shown, shown], label);
        // With an Effect, Roku squeezes a picture into its box instead of cropping it.
        if (shown) assert.deepStrictEqual([picture.getField("effect") === null, top.findNode("cutCorners").getField("visible")], [cropped, cropped], label);
        assert.strictEqual(new Set(asked.map(([address]) => address)).size, answers.length, `${label}: Roku never answers a retry from memory`);
        assert.ok(asked.every(([address, token]) => address.startsWith("http://tv/art?v=1") && token === "t"), label);
        assert.deepStrictEqual(interp.warnings, [], label);
    }
});

test("requests made through AppState are heard once, however often AppState changes", () => {
    const cases = [
        ["components/widgets/ToastHost.bs", "ToastHost", "onAppStateSet", "notification"],
        ["components/widgets/BrowsePreview.bs", "BrowsePreview", "bindPreviewRequests", "browsePreviewRequest"],
        ["components/screens/MusicPlayerScreen.bs", "MusicPlayerScreen", "observeMusicRequests", "musicRequest"],
    ];
    for (const [file, type, handler, field] of cases) {
        const interp = new Interpreter();
        interp.loadFile(file);
        const m = new AA();
        const top = new Node(interp, type);
        const appState = new Node(interp, "AppState");
        top.fields.set("appState", appState);
        m.set("top", top);
        for (let i = 0; i < 3; i += 1) interp.callByName(handler, [], m);
        assert.strictEqual(appState.observers.get(field.toLowerCase()).length, 1, type);
    }
});

test("nothing can be read once the library is cleared or belongs to another server or Kid Mode", () => {
    const result = run(LIBRARY_FILES, `
    result.seen = []
    for each change in ["forgotten", "other server", "other rules"]${ANSWERING}
        ' Fill the answers it keeps.
        library.callFunc("libraryGrid", { data: { kind: "show" }, first: 0, count: 10 })
        library.callFunc("libraryNextEpisode", { entry: bundle.entries[12] })
        library.callFunc("libraryHasShow", { title: "Wire" })
        library.callFunc("librarySuggest", { entry: bundle.entries[0] })
        if change = "forgotten" then library.callFunc("libraryClear", {})
        if change = "other server" then library.callFunc("libraryStatus", { server: "server-b", family: "off" })
        if change = "other rules" then library.callFunc("libraryStatus", { server: "server-a", family: "kids" })
        page = library.callFunc("libraryPage", { tab: "movies" })
        result.seen.Push([
            library.callFunc("libraryGrid", { data: { kind: "show" }, first: 0, count: 10 }).total
            library.callFunc("libraryNextEpisode", { entry: bundle.entries[12] })
            library.callFunc("libraryHasShow", { title: "Wire" })
            library.callFunc("librarySuggest", { entry: bundle.entries[0] }).items.Count()
            library.callFunc("libraryExtras", { key: "seed" }).Count()
            library.callFunc("libraryEntry", { key: "seed" })
            library.callFunc("libraryGroup", { kind: "show", name: "Wire" })
            page.recent.cards.Count() + page.top.cards.Count()
        ])
    end for`);
    assert.deepStrictEqual(result.seen, Array(3).fill([0, null, false, 0, 0, null, null, 0]));
});
