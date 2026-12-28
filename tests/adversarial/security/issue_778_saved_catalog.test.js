// Issue #778: "Treat a missing, damaged, old-format or different-server copy as
// no copy, and load as today."
//
// The TV reads its catalog over plain HTTP on the LAN. One forged answer must
// not outlive the attacker: once the real server is back, opening the library
// has to load as it did before the catalog was saved.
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
    "source/CatalogCards.bs", "source/QuickAccess.bs", "components/tasks/CatalogTask.bs",
    "components/app/MediaLibrary.bs", "components/screens/BrowseScreen.bs",
];

// Only the platform, the registry and the server are stood in for.
const PLATFORM = `
function ReadIfPresent(path)
    for each name in ListDir("tmp:/")
        if "tmp:/" + name = path then return ReadAsciiFile(path)
    end for
    return ""
end function
function Swarm_Registry_LoadSettings()
    return {}
end function
function Swarm_Registry_LoadConnection()
    return { serverFingerprint: "home" }
end function
function Swarm_Registry_WatchSnapshot()
    return {}
end function
function Swarm_Registry_WatchlistSnapshot()
    return {}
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
`;

let scripts;
test.before(async () => {
    // Compiled in memory, so no other suite shares the output.
    const program = new Program({ rootDir: path.join(roku, "src"), logLevel: "error" });
    for (const file of [...files, "source/Registry.bs"]) {
        program.setFile("source/" + path.basename(file), fs.readFileSync(path.join(roku, "src", file), "utf8"));
    }
    program.validate();
    scripts = await Promise.all(files.map(async (file) => {
        const { code } = await program.getTranspiledFileContents("source/" + path.basename(file));
        return code
            .replace(/^(sub|function) (init|doRun)\(/gm, "$1 $2_" + path.basename(file, ".bs") + "(")
            .replaceAll("cachefs:/", "tmp:/")
            .replaceAll("ReadAsciiFile(", "ReadIfPresent(")
            .replaceAll('CreateObject("roSGNode", ', "NodeFor(");
    }));
});

// First launch gets `entry` from the network; the next one has the real server.
function reopenAfter(entry) {
    const dir = fs.mkdtempSync(path.join(process.env.CHOMP_SCRATCH_DIR || os.tmpdir(), "swarm-778-"));
    const literal = (value) => `ParseJson("${JSON.stringify(value).replaceAll('"', '""')}")`;
    const real = { thumbprint: "real", entries: [
        { kind: "movie", title: "Film", entry_key: "film", fingerprint: "film" },
        { kind: "movie", title: "Second", entry_key: "second", fingerprint: "second" },
    ] };
    try {
        const script = path.join(dir, "main.brs");
        fs.writeFileSync(script, [PLATFORM, FAKE_LIBRARY, `
sub Main()
    m.manifest = ${literal({ thumbprint: "first", entries: [entry] })}
    m.top = { baseUrl: "http://tv", authToken: "token", serverFingerprint: "home", knownThumbprint: "", currentThumbprint: "" }
    doRun_CatalogTask()

    m.manifest = ${literal(real)}
    m.top = NodeFor("BrowseScreen")
    m.top.appState = NodeFor("AppState")
    m.top.appState.Append({ serverFingerprint: "home", serverBaseUrl: "http://tv", authToken: "token", catalogThumbprint: "real", mediaLibrary: FakeLibrary() })
    m.top.screenData = {}
    init_BrowseScreen()
    maybePopulate()
    screen = m.top
    m.top = m.catalogTask
    doRun_CatalogTask()
    savedFirst = m.top.savedResult <> invalid
    m.top = screen
    onSavedCatalog()
    onCatalogResult()
    titles = []
    for each shown in LibraryEntries()
        titles.Push(shown.title)
    end for
    print "RESULT " + FormatJson({ savedfirst: savedFirst, titles: titles })
end sub`, ...scripts].join("\n"));
        const { stdout, stderr } = spawnSync(process.execPath, [brs, "-r", dir, script], { encoding: "utf8" });
        const line = stdout.split("\n").find((text) => text.startsWith("RESULT "));
        return line ? JSON.parse(line.slice(7)) : { crashed: stderr.replaceAll(dir, "").trim() };
    } finally {
        fs.rmSync(dir, { recursive: true, force: true });
    }
}

test("one forged catalog does not keep crashing the library after the real server returns", () => {
    const film = { kind: "movie", title: "Old", entry_key: "old", fingerprint: "old", artwork_etag: "v1" };
    const without = (key) => Object.fromEntries(Object.entries(film).filter(([name]) => name !== key));

    // Control: a well-formed saved copy is shown first, then replaced.
    assert.deepEqual(reopenAfter(film), { savedfirst: true, titles: ["Film", "Second"] }, "well-formed");

    const outcomes = {};
    for (const [label, entry] of [
        ["no title", without("title")],
        ["no entry key", without("entry_key")],
        ["no fingerprint", without("fingerprint")],
        ["artwork tag of the wrong type", { ...film, artwork_etag: 7 }],
    ]) {
        const { crashed, titles } = reopenAfter(entry);
        outcomes[label] = crashed || titles;
    }
    // Dropping the bad entry, not saving it, or rejecting the copy all pass.
    assert.deepEqual(outcomes, {
        "no title": ["Film", "Second"],
        "no entry key": ["Film", "Second"],
        "no fingerprint": ["Film", "Second"],
        "artwork tag of the wrong type": ["Film", "Second"],
    });
});
