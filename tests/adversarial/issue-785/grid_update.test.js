// Issue #785: "Extras, next episode, suggestions, grids and Buzz give the same
// results in the same order."
// The server's newer library can arrive while Browse All is open. The preview
// must still be of the title in focus, as it was when the grid held its own list.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const { createRequire } = require("node:module");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { FAKE_LIBRARY } = require("../../../clients/tv-roku/tests/fake_library");

const roku = path.resolve(__dirname, "../../../clients/tv-roku");
const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-785-"));
process.on("exit", () => fs.rmSync(directory, { recursive: true, force: true }));
let tools = roku;
if (!fs.existsSync(path.join(roku, "node_modules/.package-lock.json"))) {
    tools = path.join(directory, "tools");
    fs.mkdirSync(tools);
    for (const name of ["package.json", "package-lock.json"]) fs.copyFileSync(path.join(roku, name), path.join(tools, name));
    execFileSync("npm", ["ci", "--no-audit", "--no-fund"], { cwd: tools, stdio: "inherit" });
}
const local = createRequire(path.join(tools, "package.json"));
const brs = path.join(path.dirname(local.resolve("@rokucommunity/brs/package.json")), "bin/cli.js");

const files = [
    "source/CatalogGrouping.bs", "source/FamilyMode.bs", "source/CatalogStore.bs", "source/Artwork.bs",
    "source/CatalogCards.bs", "source/QuickAccess.bs", "components/app/MediaLibrary.bs",
    "components/screens/BrowseAllScreen.bs",
];

async function compile() {
    const { Program } = local("brighterscript");
    const program = new Program({ rootDir: path.join(roku, "src"), logLevel: "error" });
    for (const file of [...files, "source/Registry.bs"]) {
        program.setFile("source/" + path.basename(file), fs.readFileSync(path.join(roku, "src", file), "utf8"));
    }
    program.validate();
    return Promise.all(files.map(async (file) => {
        const { code } = await program.getTranspiledFileContents("source/" + path.basename(file));
        return code
            .replace(/^sub init\(/gm, `sub init_${path.basename(file, ".bs")}(`)
            .replaceAll('CreateObject("roSGNode", ', "NodeFor(");
    }));
}

const literal = (value) => `ParseJson("${JSON.stringify(value).replace(/"/g, '""')}")`;
const film = (title) => ({ kind: "movie", entry_key: title, fingerprint: title, title });
const before = Array.from({ length: 20 }, (_, i) => film(`Film ${i + 10}`));

const MAIN = `
function NodeFor(kind)
    return {
        kind: kind, children: []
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
        findNode: function(id)
            if m[id] = invalid then m[id] = NodeFor(id)
            return m[id]
        end function
        callFunc: sub(name, params)
        end sub
    }
end function
' What CatalogTask answers with.
function answerOf(entries, thumbprint)
    bundle = Swarm_CatalogStore_Prepare(entries, invalid)
    bundle.Append({ ok: true, server: "home", family: "off", thumbprint: thumbprint, errorMessage: "" })
    return { result: Swarm_CatalogStore_Pack(bundle) }
end function
sub adopt(task)
    m.library.callFunc("libraryAdopt", { task: task, source: "result", server: "home", family: "off" })
end sub
sub Main()
    m.library = FakeLibrary()
    adopt(answerOf(${literal(before)}, "one"))
    newer = answerOf(${literal([film("A new film"), ...before])}, "two")
    m.top = NodeFor("BrowseAllScreen")
    m.top.appState = NodeFor("AppState")
    m.top.appState.Append({ serverBaseUrl: "http://tv", authToken: "t", mediaLibrary: m.library })
    m.top.screenData = { kind: "movie", title: "Top Rated" }
    init_BrowseAllScreen()
    loadBrowseGrid()
    seen = []
    for each key in ["right", "right", "update", "down", "up", "left"]
        if key = "update"
            adopt(newer)
        else
            onKeyEvent(key, true)
        end if
        focused = ""
        for each tile in m.top.findNode("browseGridTiles").children
            if tile.isFocused = true then focused = tile.placeholderTitle
        end for
        seen.Push({ after: key, focused: focused, previewed: m.top.appState.browsePreviewRequest.entry.title })
    end for
    print "RESULT " + FormatJson(seen)
end sub
`;

test("a grid previews the title in focus after a newer library arrives", async () => {
    const sources = [...await compile(), FAKE_LIBRARY, MAIN].map((code, i) => {
        const file = path.join(directory, `${i}.brs`);
        fs.writeFileSync(file, code);
        return file;
    });
    const output = execFileSync(process.execPath, [brs, ...sources], { encoding: "utf8", timeout: 60_000 });
    const line = output.split("\n").find((text) => text.startsWith("RESULT "));
    assert.ok(line, output);
    const seen = JSON.parse(line.slice("RESULT ".length));
    assert.equal(seen.length, 6);
    assert.equal(seen[1].focused, "Film 12");
    for (const { after, focused, previewed } of seen) {
        assert.equal(previewed, focused, `after "${after}" the grid is on ${focused} but previews ${previewed}`);
    }
});
