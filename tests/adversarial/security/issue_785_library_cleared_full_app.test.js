// Issue #785: "Forgetting or changing servers, or changing Kid Mode, clears
// everything."
// Runs the whole Roku app (MainScene and every screen, task and component it
// mounts) in the headless BrightScript runner, which gives each component its
// own memory as a Roku does. The viewer's key presses go through the real
// screens. Only the network, the registry, task threads and Roku's own dialogs
// and players are stood in for.
const assert = require("node:assert/strict");
const { execFile, execFileSync } = require("node:child_process");
const fs = require("node:fs");
const { createRequire } = require("node:module");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { promisify } = require("node:util");

const roku = path.resolve(__dirname, "../../../clients/tv-roku");
const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-785-full-app-"));
process.on("exit", () => fs.rmSync(directory, { recursive: true, force: true }));
let tools = roku;
// npm writes .package-lock.json last, so a half-finished install does not count.
if (!fs.existsSync(path.join(roku, "node_modules/.package-lock.json"))) {
    tools = path.join(directory, "tools");
    fs.mkdirSync(tools);
    for (const name of ["package.json", "package-lock.json"]) fs.copyFileSync(path.join(roku, name), path.join(tools, name));
    execFileSync("npm", ["ci", "--no-audit", "--no-fund"], { cwd: tools, stdio: "inherit" });
}
const local = createRequire(path.join(tools, "package.json"));
const bsc = path.join(path.dirname(local.resolve("brighterscript/package.json")), "dist/cli.js");
const brs = path.join(path.dirname(local.resolve("@rokucommunity/brs/package.json")), "bin/cli.js");

// ---- the platform ----

const fields = (types) => Object.entries(types).map(([id, type]) => `<field id="${id}" type="${type}" />`).join("\n");
const NODES = {
    // RUN puts a task in a queue, so the test decides when it runs.
    Task: ["Node", `<field id="control" type="string" alwaysNotify="true" onChange="onTestControl" />
<function name="testRun" />${fields({ state: "string", functionName: "string" })}`, `
sub onTestControl()
    if m.top.control <> "RUN" then return
    m.top.state = "run"
    _brs_.testData.tasks.Push(m.top)
end sub
sub testRun(unused)
    doRun()
    m.top.state = "stop"
end sub`],
    Video: ["Group", fields({ control: "string", state: "string", position: "float", content: "node", width: "float", height: "float", enableUI: "boolean", mute: "boolean" })],
    Audio: ["Node", fields({ control: "string", state: "string", position: "float", notificationInterval: "float", content: "node" })],
    BusySpinner: ["Group", fields({ control: "string", poster: "node" }), `
sub init()
    m.top.poster = CreateObject("roSGNode", "Poster")
end sub`],
    RSGPalette: ["Node", fields({ colors: "assocarray" })],
    TextEditBox: ["Group", fields({ maxTextLength: "integer" })],
    StandardPinPadDialog: ["Group", `<field id="buttonSelected" type="integer" alwaysNotify="true" />
${fields({ title: "string", buttons: "array", pin: "string", textEditBox: "node", close: "boolean" })}`, `
sub init()
    m.top.textEditBox = CreateObject("roSGNode", "TextEditBox")
end sub`],
};

const NETWORK = `
function TestTransfer()
    return {
        SetRequest: sub(method)
        end sub
        SetUrl: sub(url)
            _brs_.testData.request = url
        end sub
        AddHeader: sub(name, value)
        end sub
        EnableEncodings: sub(enabled)
        end sub
        RetainBodyOnError: sub(retained)
        end sub
        SetCertificatesFile: sub(file)
        end sub
        InitClientCertificates: sub()
        end sub
        SetMessagePort: sub(port)
        end sub
        AsyncGetToString: function()
            return true
        end function
        AsyncPostFromString: function(body)
            return true
        end function
    }
end function
' Whatever the viewer does while this request waits happens first.
function TestReply()
    data = _brs_.testData
    url = data.request
    reply = {
        kind: "roUrlEvent", body: data.answers[url]
        GetResponseCode: function()
            return 200
        end function
        GetString: function()
            return m.body
        end function
    }
    if data.meanwhile.steps <> invalid and url = data.meanwhile.url
        steps = data.meanwhile.steps
        data.meanwhile = {}
        TestAct(steps)
    end if
    if reply.body = invalid then return invalid
    return reply
end function
`;

const REGISTRY = `
function TestSection(name)
    saved = _brs_.testData.registry
    if saved[name] = invalid then saved[name] = {}
    return {
        section: saved[name]
        Exists: function(key)
            return m.section.DoesExist(key)
        end function
        Read: function(key)
            return m.section[key]
        end function
        Write: function(key, value)
            m.section[key] = value
            return true
        end function
        Delete: function(key)
            return m.section.Delete(key)
        end function
        Flush: function()
            return true
        end function
    }
end function
function TestStorage()
    return {
        GetSpaceAvailable: function()
            return 32768
        end function
    }
end function
function TestDigest()
    return {
        Setup: sub(kind)
        end sub
        Process: function(bytes)
            return "digest of " + bytes.ToAsciiString()
        end function
    }
end function
`;

// A missing file reads as "" on a Roku; the runner throws instead.
const FILES = `
function TestRead(path)
    for each name in ListDir("tmp:/")
        if "tmp:/" + name = path then return ReadAsciiFile(path)
    end for
    return ""
end function
`;

// Every text in the library's own memory, whatever it is kept in.
const MEMORY = `
function testMemory(unused)
    found = {}
    for each name in m
        if name <> "top" and name <> "global" then testTexts(m[name], found)
    end for
    return found.Keys()
end function
sub testTexts(value, found)
    if value = invalid then return
    if GetInterface(value, "ifString") <> invalid
        found[value] = true
    else if GetInterface(value, "ifAssociativeArray") <> invalid
        for each key in value
            testTexts(value[key], found)
        end for
    else if GetInterface(value, "ifArray") <> invalid
        for each item in value
            testTexts(item, found)
        end for
    end if
end sub
`;

// One step of a case: a remote key, or one of the words below.
const STEPS = `
sub TestAct(steps)
    data = _brs_.testData
    for each action in steps
        if action = "run"
            while data.tasks.Count() > 0
                task = data.tasks.Shift()
                if task.subtype() = "ServerCodeTask"
                    ' It asks until somebody enters its code.
                    data.codeTask = task
                else if task.control <> "STOP"
                    task.callFunc("testRun", 0)
                end if
            end while
        else if action = "approve"
            ' The owner enters the code on the other server.
            TestAct(["run"])
            data.codeTask.callFunc("testRun", 0)
        else if action = "pin"
            data.scene.dialog.pin = "1234"
            data.scene.dialog.buttonSelected = 0
        else if action = "silent"
            data.answers = {}
        else if action = "ask"
            ' Fills the answers the library keeps.
            library = data.scene.findNode("mediaLibrary")
            episode = { kind: "episode", entry_key: "e", fingerprint: "e", title: "Pilot", show_title: "home drama", season: 1, episode: 1 }
            library.callFunc("libraryNextEpisode", { entry: episode })
            library.callFunc("libraryHasShow", { title: "home drama" })
            library.callFunc("librarySuggest", { entry: episode })
            library.callFunc("libraryGroup", { kind: "artist", name: "home song" })
            library.callFunc("libraryGrid", { data: { kind: "show" }, first: 0, count: 10 })
        else if action = "restart"
            data.tasks = []
            data.scene = CreateObject("roSGScreen").CreateScene("MainScene")
        else if action = "look"
            state = data.scene.findNode("appState")
            shared = []
            for each name in ["screenData", "browsePreviewRequest", "musicRequest", "notification"]
                shared.Push(FormatJson(state[name]))
            end for
            page = []
            TestPage(data.scene.findNode("screenContainer"), page)
            memory = data.scene.findNode("mediaLibrary").callFunc("testMemory", 0)
            data.seen.Push({ screen: state.currentScreen, memory: TestPlain(memory), shared: TestPlain(shared), page: TestPlain(page) })
        else
            data.scene.findNode("screenContainer").getChild(0).callFunc("onKeyEvent", action, true)
        end if
    end for
end sub
' The runner's FormatJson leaves quotes in a text unescaped.
function TestPlain(texts)
    plain = []
    for each text in texts
        plain.Push(text.Replace(Chr(34), " "))
    end for
    return plain
end function
sub TestPage(node, page)
    for each name in ["text", "placeholderTitle", "caption"]
        if node.hasField(name) then page.Push(node.getField(name))
    end for
    for i = 0 to node.getChildCount() - 1
        TestPage(node.getChild(i), page)
    end for
end sub
`;

function buildApp() {
    const app = path.join(directory, "app");
    execFileSync(process.execPath, [bsc, "--project", "bsconfig.json", "--staging-folder-path", app,
        "--out-file", path.join(directory, "app.zip"), "--create-package", "false", "--log-level", "error"],
    { cwd: roku, stdio: "inherit" });
    const edit = (file, from, to) => {
        const code = fs.readFileSync(path.join(app, file), "utf8");
        assert.ok(code.includes(from), `${file} no longer has ${from}`);
        fs.writeFileSync(path.join(app, file), code.replace(from, () => to));
    };
    const extra = { "Http.brs": NETWORK + STEPS, "Registry.brs": REGISTRY, "CatalogStore.brs": FILES, "MediaLibrary.brs": MEMORY };
    for (const name of fs.readdirSync(app, { recursive: true }).filter((file) => file.endsWith(".brs"))) {
        const code = fs.readFileSync(path.join(app, name), "utf8")
            .replaceAll('CreateObject("roRegistrySection", ', "TestSection(")
            .replaceAll('CreateObject("roRegistry")', "TestStorage()")
            .replaceAll('CreateObject("roEVPDigest")', "TestDigest()")
            .replaceAll('CreateObject("roUrlTransfer")', "TestTransfer()")
            .replaceAll("wait(timeoutMs, port)", "TestReply()")
            .replaceAll("type(event)", "event.kind")
            .replaceAll("m.top.getScene()", "_brs_.testData.scene")
            .replaceAll("ReadAsciiFile(", "TestRead(")
            .replaceAll("cachefs:/", "tmp:/")
            .replaceAll("sleep(250)", "");
        fs.writeFileSync(path.join(app, name), code + (extra[path.basename(name)] ?? ""));
    }
    edit("components/app/MediaLibrary.xml", "<interface>", '<interface><function name="testMemory" />');
    edit("components/app/MainScene.xml", "<interface>", '<interface><field id="dialog" type="node" />');
    for (const name of ["Albums", "Browse", "BrowseAll", "Dashboard", "MovieDetail", "Seasons", "Settings"]) {
        edit(`components/screens/${name}Screen.xml`, "<interface>", '<interface><function name="onKeyEvent" />');
    }
    // An unset assocarray field is invalid on a Roku; the runner starts it as {}.
    edit("components/app/MainScene.brs", "    screen.appState = m.appState\n",
        '    if screen.hasField("screenData") then screen.screenData = invalid\n    screen.appState = m.appState\n');
    fs.mkdirSync(path.join(app, "components/platform"));
    for (const [name, [parent, declared, code = "sub testNothing()\nend sub"]] of Object.entries(NODES)) {
        fs.writeFileSync(path.join(app, `components/platform/${name}.brs`), `${code}\n`);
        fs.writeFileSync(path.join(app, `components/platform/${name}.xml`), `<?xml version="1.0" encoding="utf-8" ?>
<component name="${name}" extends="${parent}">
<script type="text/brightscript" uri="pkg:/components/platform/${name}.brs" />
<interface>${declared}</interface>
</component>
`);
    }
    return app;
}

// ---- three servers, each with five titles only it has ----

const libraryOf = (server) => {
    const title = (kind, name, extra) => ({
        kind, entry_key: `${server} ${name}`, fingerprint: `${server} ${name}`, title: `${server} ${name}`, ...extra,
    });
    return [
        title("movie", "gentle", { rating: "G", genres: ["Drama"] }),
        title("movie", "violent", { rating: "R", genres: ["Drama"] }),
        title("episode", "cartoon", { rating: "TV-Y", show_title: `${server} cartoon`, season: 1, episode: 1 }),
        title("episode", "drama", { rating: "TV-MA", show_title: `${server} drama`, season: 1, episode: 1 }),
        title("track", "song", { artist: `${server} song`, album: "First" }),
    ];
};
const all = (server) => ["cartoon", "drama", "gentle", "song", "violent"].map((name) => `${server} ${name}`);
const namesIn = (texts) => [...new Set(texts.join("\n").match(/(?:home|other|demo) (?:cartoon|drama|gentle|song|violent)/g))].sort();

const ADDRESS = { home: "http://192.168.0.2:8546", other: "http://192.168.0.3:8546", demo: "https://demo.example" };
const SERVICE = "https://stun.swarm-media.tv/api/v1";
const answers = {
    [`${SERVICE}/demo`]: { available: true },
    [`${SERVICE}/demo/join`]: { access_token: "access", device_id: "tv", swarm: { id: "public" } },
    [`${SERVICE}/swarms/public/devices`]: {
        devices: [{ device_type: "server", device_id: "server", cert_fingerprint: "demo", metadata: { http_url: ADDRESS.demo } }],
    },
};
for (const [server, address] of Object.entries(ADDRESS)) {
    answers[`${address}/catalog/thumbprint`] = { thumbprint: server };
    answers[`${address}/catalog/manifest`] = { thumbprint: server, entries: libraryOf(server) };
}
// The code on screen is taken by the second server.
Object.assign(answers, {
    [`${SERVICE}/activations`]: { activation_id: "a", poll_token: "p", code: "12345678", access_token: "access" },
    [`${SERVICE}/activations/a`]: { status: "approved", device_id: "tv", swarm: { id: "own" } },
    [`${SERVICE}/swarms/own/devices`]: {
        devices: [{ device_type: "server", name: "Other", cert_fingerprint: "other", online: true,
            metadata: { peer_addr: "192.168.0.3:4000", http_media_port: "8546" } }],
    },
});

// ---- what the viewer does ----

const times = (count, key) => Array(count).fill(key);
// The library's Settings icon opens My Servers, which leads on to Settings.
const myServers = [...times(4, "right"), "OK"];
const settings = [...myServers, "right", "right", "OK"];
const family = [...settings, "right", "OK", "down", "OK"];
// Movies up to G and shows up to TV-Y, then Save changes.
const kidModeOn = [...family, "pin", "pin", ...times(3, "down"), "OK", "down", "OK", "down", "down", "OK"];
const hideShows = [...family, "pin", "down", "OK", ...times(5, "down"), "OK"];
const kidModeOff = [...family, "pin", ...times(7, "down"), "OK"];
// From Settings, back through My Servers.
const openLibrary = ["back", "back", "run"];
// On My Servers: the saved server, Remove this server, then Remove.
const remove = ["down", "OK", "OK", "right", "OK"];
const forget = [...myServers, ...remove];
// Use another server.
const pairAnother = [...myServers, "right", "OK", "approve", "run"];

const forChildren = ["home cartoon", "home gentle", "home song"];
const cases = [
    {
        label: "Kid Mode turned on, changed and turned off",
        steps: ["run", "ask", "look", ...kidModeOn, "look", ...openLibrary, "ask", "look",
            ...hideShows, "look", ...openLibrary, "ask", "look", ...kidModeOff, "look", ...openLibrary, "look"],
        holds: [all("home"), [], forChildren, [], ["home gentle", "home song"], [], all("home")],
    },
    {
        label: "Kid Mode turned on, then the server stops answering and the app restarts",
        steps: ["run", "ask", ...kidModeOn, "silent", ...openLibrary, "look", "restart", "run", "OK", "run", "look"],
        holds: [[], []],
        endsOn: "catalog",
    },
    {
        label: "forgotten, demo joined, another server paired and then forgotten",
        steps: ["run", "ask", ...forget, "look", "run", "down", "OK", "run", "look",
            ...pairAnother, "look", ...forget, "look"],
        holds: [[], all("demo"), all("other"), []],
    },
    {
        label: "another server paired from My Servers",
        steps: ["run", "ask", ...pairAnother, "look"],
        holds: [all("other")],
    },
    {
        label: "Kid Mode turned on during the download",
        meanwhile: kidModeOn,
        steps: ["run", "look", ...openLibrary, "look"],
        holds: [[], forChildren],
    },
    {
        label: "Kid Mode turned on and the library reopened before the first download ends",
        meanwhile: [...kidModeOn, ...openLibrary],
        // The late answer is also the last one saved for the next launch.
        steps: ["run", "look", "restart", "run", "look"],
        holds: [forChildren, forChildren],
        endsOn: "catalog",
    },
    {
        label: "forgotten during the download",
        meanwhile: forget,
        steps: ["run", "look", "restart", "run", "look"],
        holds: [[], []],
        endsOn: "dashboard",
    },
    {
        label: "another server paired during the download",
        meanwhile: pairAnother,
        steps: ["run", "look", "restart", "run", "look"],
        holds: [all("other"), all("other")],
        endsOn: "catalog",
    },
];

const literal = (value) => `ParseJson("${JSON.stringify(value).replace(/"/g, '""')}")`;

async function play(app, { steps, meanwhile }, index) {
    const data = {
        answers: Object.fromEntries(Object.entries(answers).map(([url, body]) => [url, JSON.stringify(body)])),
        meanwhile: meanwhile ? { url: `${ADDRESS.home}/catalog/manifest`, steps: meanwhile } : {},
        registry: {
            swarm_auth: { token: "home token" },
            swarm_conn: { connection: JSON.stringify({ baseUrl: ADDRESS.home, serverName: "Home", serverFingerprint: "home", httpCaPem: "" }) },
        },
        tasks: [],
        seen: [],
    };
    const main = path.join(directory, `main${index}.brs`);
    fs.writeFileSync(main, `${STEPS}
sub Main()
    _brs_.testData = ${literal(data)}
    TestAct(["restart"])
    TestAct(${literal(steps)})
    print "RESULT " + FormatJson(_brs_.testData.seen)
end sub
`);
    const { stdout, stderr } = await promisify(execFile)(process.execPath, [brs, "-n", "-r", app, main],
        { cwd: directory, maxBuffer: 1 << 26, timeout: 120_000 });
    const line = stdout.split("\n").find((text) => text.startsWith("RESULT "));
    assert.ok(line, `the app stopped:\n${stdout}\n${stderr}`);
    return JSON.parse(line.slice("RESULT ".length));
}

test("no title outlives the server or the Kid Mode rules it came from", { concurrency: 4 }, async (t) => {
    const app = buildApp();
    await Promise.all(cases.map((entry, index) => t.test(entry.label, async () => {
        const seen = await play(app, entry, index);
        assert.deepEqual(seen.map(({ memory }) => namesIn(memory)), entry.holds, "titles in the library's memory");
        seen.forEach(({ page, shared }, i) => {
            for (const [place, texts] of Object.entries({ page, shared })) {
                assert.deepEqual(namesIn(texts).filter((name) => !entry.holds[i].includes(name)), [], `left in ${place} at look ${i + 1}`);
            }
        });
        if (entry.endsOn) assert.equal(seen.at(-1).screen, entry.endsOn);
    })));
});
