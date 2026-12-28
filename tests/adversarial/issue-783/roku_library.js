// Runs the real Roku library page headlessly for the issue #783 review suites.
// Compiled in memory, so parallel suites never share the build output folder.
// Only the platform is stood in for: the registry and SceneGraph nodes.
const { execFile, execFileSync } = require("node:child_process");
const fs = require("node:fs");
const { createRequire } = require("node:module");
const os = require("node:os");
const path = require("node:path");
const { FAKE_LIBRARY } = require("../../../clients/tv-roku/tests/fake_library");

const roku = path.resolve(__dirname, "../../../clients/tv-roku");
// npm writes .package-lock.json last, so a half-finished install does not count.
// Without a finished one, install privately: suites run in parallel, and two
// installs into the checkout collide.
let tools = roku;
if (!fs.existsSync(path.join(roku, "node_modules/.package-lock.json"))) {
    tools = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-783-tools-"));
    process.on("exit", () => fs.rmSync(tools, { recursive: true, force: true }));
    for (const name of ["package.json", "package-lock.json"]) fs.copyFileSync(path.join(roku, name), path.join(tools, name));
    execFileSync("npm", ["ci", "--no-audit", "--no-fund"], { cwd: tools, stdio: "inherit" });
}
const local = createRequire(path.join(tools, "package.json"));
const brs = path.join(path.dirname(local.resolve("@rokucommunity/brs/package.json")), "bin/cli.js");
const rootDir = path.join(roku, "src");
const files = [
    "source/CatalogGrouping.bs", "source/FamilyMode.bs", "source/CatalogStore.bs", "source/Artwork.bs",
    "source/CatalogCards.bs", "source/QuickAccess.bs", "source/Theme.bs", "components/tasks/SearchTask.bs",
    "components/app/MediaLibrary.bs", "components/screens/BrowseScreen.bs",
];

const literal = (value) => `ParseJson("${JSON.stringify(value).replace(/"/g, '""')}")`;

const platform = `
function Swarm_Registry_LoadSettings()
    return { family: invalid }
end function
function Swarm_Registry_WatchSnapshot()
    return {}
end function
function Swarm_Registry_WatchlistSnapshot()
    return {}
end function
function Swarm_Registry_IndexByEpisode(entries)
    return {}
end function
function NodeFor(kind)
    node = {
        kind: kind, children: [], observers: {}, called: [], translation: [0, 0], entryUrl: "", text: "", isFocused: false, parent: true
        getScene: function()
            return {}
        end function
        appendChild: sub(child)
            m.children.Push(child)
        end sub
        removeChildrenIndex: sub(count, index)
            for i = 1 to count
                m.children.Delete(index)
            end for
        end sub
        getChildCount: function()
            return m.children.Count()
        end function
        getParent: function()
            return m.parent
        end function
        observeField: sub(name, handler)
            m.observers[name] = handler
        end sub
        unobserveField: sub(name)
            m.observers.Delete(name)
        end sub
        hasField: function(name)
            return false
        end function
        setFocus: sub(on)
        end sub
        isInFocusChain: function()
            return true
        end function
        findNode: function(id)
            if m.byId = invalid then m.byId = {}
            if m.byId[id] = invalid then m.byId[id] = NodeFor(id)
            return m.byId[id]
        end function
        callFunc: sub(name, params)
            m.called.Push(name)
        end sub
    }
    if kind = "SearchTask" then m.searches.Push(node)
    return node
end function

sub mount(bundle, screenData)
    appState = NodeFor("AppState")
    appState.Append({ serverFingerprint: "server-a", serverBaseUrl: "http://tv", authToken: "t", catalogThumbprint: "", mediaLibrary: FakeLibrary(bundle), catalogTask: invalid, catalogUnverified: false })
    m.top = NodeFor("BrowseScreen")
    m.top.appState = appState
    m.top.screenData = screenData
    init_BrowseScreen()
    maybePopulate()
end sub
' A newer library arrives while the page is on show.
sub useCatalogBundle(bundle, keep)
    GetGlobalAA().bundle = bundle
    libraryDropIndexes()
    useCatalog(keep)
end sub
sub press(keys)
    for each key in keys
        onKeyEvent(key, true)
    end for
end sub
sub search(query)
    m.searchDialog = { text: query }
    onSearchButton()
end sub
' A search's task finishes; the page hears of it only if it still listens.
sub answer(task)
    screen = m.top
    m.top = task
    doRun_SearchTask()
    m.top = screen
    if task.observers.result <> invalid then onSearchResult()
end sub
function titles()
    shown = []
    for each id in orderedShelfIds()
        for each action in m.shelves[id].actions
            if action.item <> invalid then shown.Push(action.item.title)
        end for
    end for
    return shown
end function
function bundleOf(entries, thumbprint)
    bundle = Swarm_CatalogStore_Prepare(entries, invalid)
    bundle.Append({ ok: true, server: "server-a", family: "off", thumbprint: thumbprint })
    return bundle
end function
`;

let compiled;
async function compile() {
    const { Program } = local("brighterscript");
    const program = new Program({ rootDir, logLevel: "error" });
    for (const file of [...files, "source/Registry.bs"]) {
        program.setFile("source/" + path.basename(file), fs.readFileSync(path.join(rootDir, file), "utf8"));
    }
    program.validate();
    return Promise.all(files.map(async (file) => {
        const { code } = await program.getTranspiledFileContents("source/" + path.basename(file));
        return code
            .replace(/^(sub|function) (init|doRun)\(/gm, "$1 $2_" + path.basename(file, ".bs") + "(")
            .replaceAll("cachefs:/", "tmp:/")
            .replaceAll('CreateObject("roSGNode", ', "NodeFor(");
    }));
}

async function run(body) {
    compiled ??= compile();
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-783-"));
    try {
        const main = `${platform}${FAKE_LIBRARY}
sub Main()
    m.searches = []
    result = {}
${body}
    print "RESULT " + FormatJson(result)
end sub
`;
        const sources = [...await compiled, main].map((code, i) => {
            const file = path.join(directory, `${i}.brs`);
            fs.writeFileSync(file, code);
            return file;
        });
        const output = execFileSync(process.execPath, [brs, ...sources], { encoding: "utf8", timeout: 60_000 });
        const line = output.split("\n").find((text) => text.startsWith("RESULT "));
        if (!line) throw new Error(`BrightScript printed no result:\n${output}`);
        return JSON.parse(line.slice("RESULT ".length));
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

// Whether the Roku project's own catalog tests pass in a copy whose library page
// has extra code at the start of one function (of the screen unless another
// source file is named). Without a function, as shipped.
async function rokuTestsPass(functionName, code, file = "components/screens/BrowseScreen.bs") {
    // Laid out as in the repository: some tests find the toolchain from there.
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-783-"));
    const copy = path.join(root, "clients/tv-roku");
    fs.mkdirSync(copy, { recursive: true });
    // Inside a test run, node would skip the tests of a nested one.
    const { NODE_TEST_CONTEXT, ...env } = process.env;
    const node = (...args) => new Promise((resolve) => {
        execFile(process.execPath, args, { cwd: copy, env, maxBuffer: 1e8 }, (error, stdout, stderr) => resolve({ ok: !error, output: stdout + stderr }));
    });
    try {
        for (const name of ["src", "tests", "package.json", "bsconfig.json"]) {
            fs.cpSync(path.join(roku, name), path.join(copy, name), { recursive: true });
        }
        fs.symlinkSync(path.join(tools, "node_modules"), path.join(copy, "node_modules"));
        if (functionName) {
            const screen = path.join(copy, "src", file);
            const source = fs.readFileSync(screen, "utf8");
            const start = new RegExp(`^(?:sub|function) ${functionName}\\(.*\\r?\\n`, "m");
            if (!start.test(source)) throw new Error(`${file} has no ${functionName}`);
            fs.writeFileSync(screen, source.replace(start, (line) => `${line}${code}\n`));
        }
        const built = await node("node_modules/brighterscript/dist/cli.js", "--project", "bsconfig.json");
        if (!built.ok) throw new Error(built.output);
        const { ok, output } = await node("--test", "tests/catalog.test.js");
        if (!/tests [1-9]/.test(output)) throw new Error(`No Roku test ran:\n${output}`);
        return ok;
    } finally {
        fs.rmSync(root, { recursive: true, force: true });
    }
}

// Thirty films in one order on every shelf; half are "even", half "odd".
const films = Array.from({ length: 30 }, (_, i) => ({
    kind: "movie", entry_key: `k${i}`, fingerprint: `f${i}`, title: `${i % 2 ? "odd" : "even"} ${i}`,
    genres: ["Drama"], community_rating: 9 - i / 100, added_at_ms: 9000 - i,
}));

module.exports = { films, literal, rokuTestsPass, run };
