// Issue #778, regression: one bad answer from the network must not outlive it.
// Before the catalog was saved, the next launch asked the real server and
// loaded the real library.
//
// Here every field of the forged catalog has the right type, but it lists
// thousands of genres. Drawing it takes genres x entries work on the render
// thread, and CatalogTask cannot ask the server until that thread is free. Work
// is counted in loop passes, not seconds, so the result does not depend on the
// machine.
const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const { createRequire } = require("node:module");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { FAKE_LIBRARY } = require("../../../clients/tv-roku/tests/fake_library");

const roku = path.resolve(__dirname, "../../../clients/tv-roku");
const local = createRequire(path.join(roku, "package.json"));
const { Program } = local("brighterscript");
const brs = path.join(path.dirname(local.resolve("@rokucommunity/brs/package.json")), "bin/cli.js");
const files = [
    "source/Theme.bs", "source/CatalogGrouping.bs", "source/FamilyMode.bs", "source/CatalogStore.bs", "source/Artwork.bs",
    "source/CatalogCards.bs", "source/QuickAccess.bs", "source/Registry.bs", "components/tasks/CatalogTask.bs",
    "components/app/MediaLibrary.bs", "components/screens/BrowseScreen.bs",
];
// Twice what drawing an ordinary 13,000-title library takes (measured: 38 passes
// a title). The forged catalog below needs about 25 million.
const DRAW_LIMIT = 1_000_000;

// Only the platform and the server are stood in for.
const PLATFORM = `
function ReadIfPresent(path)
    for each name in ListDir("tmp:/")
        if "tmp:/" + name = path then return ReadAsciiFile(path)
    end for
    return ""
end function
function SectionFor(name)
    if m.registry = invalid then m.registry = {}
    if m.registry[name] = invalid then m.registry[name] = {}
    return {
        data: m.registry[name]
        Exists: function(key)
            return m.data.DoesExist(key)
        end function
        Read: function(key)
            return m.data[key]
        end function
        Write: function(key, value)
            m.data[key] = value
            return true
        end function
        Delete: function(key)
            return m.data.Delete(key)
        end function
        Flush: function()
            return true
        end function
    }
end function
function Swarm_Http_Get(url, token)
    return { ok: true, status: 200, json: { thumbprint: m.manifest.thumbprint } }
end function
function Swarm_Http_GetCompressed(url, token)
    return { ok: true, status: 200, body: "", json: m.manifest }
end function
function NodeFor(kind)
    return {
        children: [], translation: [0, 0], entryUrl: "", text: "", state: "stop"
        hasField: function(name)
            return false
        end function
        findNode: function(id)
            return NodeFor(id)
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
        observeField: sub(name, callback)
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
            return true
        end function
        callFunc: sub(name, args)
        end sub
    }
end function

' Every loop pass in the app's code calls this.
sub Tick()
    if m.drawing <> true then return
    m.passes = m.passes + 1
    if m.passes > ${DRAW_LIMIT} then throw "the library is stuck drawing"
end sub
' The render thread's turn: the task waits for it.
sub Draw(handler)
    task = m.top
    m.top = m.screen
    m.passes = 0
    m.drawing = true
    handler()
    m.drawing = false
    m.top = task
end sub
function launch()
    m.top = NodeFor("BrowseScreen")
    m.screen = m.top
    m.top.appState = NodeFor("AppState")
    m.top.appState.Append({ serverFingerprint: "home", serverBaseUrl: "http://tv", authToken: "token", catalogThumbprint: "real", mediaLibrary: FakeLibrary() })
    m.top.screenData = {}
    m.savedFirst = false
    try
        init_BrowseScreen()
        maybePopulate()
        m.top = m.catalogTask
        doRun_CatalogTask()
        Draw(onCatalogResult)
    catch problem
        m.drawing = false
        return { stuck: problem.message }
    end try
    titles = []
    for each shown in LibraryEntries()
        titles.Push(shown.title)
    end for
    return { titles: titles, savedfirst: m.savedFirst }
end function
sub DrawSaved()
    m.savedFirst = true
    Draw(onSavedCatalog)
end sub
`;

let scripts;
test.before(async () => {
    // Compiled in memory, so no other suite shares the output.
    const program = new Program({ rootDir: path.join(roku, "src"), logLevel: "error" });
    for (const file of files) {
        program.setFile("source/" + path.basename(file), fs.readFileSync(path.join(roku, "src", file), "utf8"));
    }
    program.validate();
    scripts = await Promise.all(files.map(async (file) => {
        const { code } = await program.getTranspiledFileContents("source/" + path.basename(file));
        return code
            .replace(/^(sub|function) (init|doRun)\(/gm, "$1 $2_" + path.basename(file, ".bs") + "(")
            // A loop over a literal list spans several lines.
            .replace(/^([ \t]*)((?:for|while) (?:.*[^[\n]|.*\[\n(?:.*\n)*?\1\]))$/gm, "$1$2\n$1    Tick()")
            .replace(/^([ \t]*)(m\.top\.savedResult = .*)$/gm, "$1$2\n$1DrawSaved()")
            .replaceAll("cachefs:/", "tmp:/")
            .replaceAll("ReadAsciiFile(", "ReadIfPresent(")
            .replaceAll('CreateObject("roRegistrySection", ', "SectionFor(")
            .replaceAll('CreateObject("roSGNode", ', "NodeFor(");
    }));
    assert.ok(scripts.join("\n").includes("DrawSaved()"), "the saved copy is drawn when the task sends it");
});

// One download gets `entries`, then the app is opened with the real server
// back. Returns each launch, up to the first that is not stuck.
function reopenAfter(entries) {
    const dir = fs.mkdtempSync(path.join(process.env.CHOMP_SCRATCH_DIR || os.tmpdir(), "swarm-778-"));
    const real = { thumbprint: "real", entries: [
        { kind: "movie", title: "Film", entry_key: "film", fingerprint: "film" },
        { kind: "movie", title: "Second", entry_key: "second", fingerprint: "second" },
    ] };
    try {
        fs.writeFileSync(path.join(dir, "first.json"), JSON.stringify({ thumbprint: "first", entries }));
        fs.writeFileSync(path.join(dir, "real.json"), JSON.stringify(real));
        const script = path.join(dir, "main.brs");
        fs.writeFileSync(script, [PLATFORM, FAKE_LIBRARY, `
sub Main()
    Swarm_Registry_SaveConnection({ serverFingerprint: "home" })
    ' The viewer has opened Settings meanwhile, so this only saves the answer.
    m.manifest = ParseJson(ReadAsciiFile("pkg:/first.json"))
    m.top = { baseUrl: "http://tv", authToken: "token", serverFingerprint: "home", familyKey: "off", knownThumbprint: "", currentThumbprint: "" }
    doRun_CatalogTask()

    launches = []
    for attempt = 1 to 2
        m.manifest = ParseJson(ReadAsciiFile("pkg:/real.json"))
        opened = launch()
        launches.Push(opened)
        if opened.titles <> invalid then exit for
    end for
    print "RESULT " + FormatJson(launches)
end sub`, ...scripts].join("\n"));
        const { stdout, stderr } = spawnSync(process.execPath, [brs, "-r", dir, script], { encoding: "utf8" });
        const line = stdout.split("\n").find((text) => text.startsWith("RESULT "));
        assert.ok(line, stderr.replaceAll(dir, "") || stdout);
        return JSON.parse(line.slice(7));
    } finally {
        fs.rmSync(dir, { recursive: true, force: true });
    }
}

test("one forged catalog with thousands of genres does not keep the library from opening", () => {
    const film = (i, genres) => ({ kind: "movie", title: `Old ${i}`, entry_key: `old${i}`, fingerprint: `old${i}`, genres });

    // Control: an ordinary saved copy is shown first, then replaced.
    assert.deepEqual(reopenAfter([film(0, ["Drama"])]), [{ savedfirst: true, titles: ["Film", "Second"] }], "ordinary");

    // About 50 KB. Twice the genres is four times the work.
    const forged = Array.from({ length: 50 }, (_, i) =>
        film(i, Array.from({ length: 100 }, (_, j) => `g${String(i * 100 + j).padStart(5, "0")}`)));
    const launches = reopenAfter(forged);
    // Not saving it, a limit, or giving up on a copy that got stuck last time all pass.
    assert.deepEqual(launches.at(-1).titles, ["Film", "Second"], `launches: ${JSON.stringify(launches)}`);
});
