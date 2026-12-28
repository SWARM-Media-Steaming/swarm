// Runs the shared navigation code headlessly (Back and forgetting the server)
// from the transpiled build. `npm test` builds first.
const assert = require("node:assert");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const staging = path.join(__dirname, "..", "out", ".roku-deploy-staging");
const brs = path.join(path.dirname(require.resolve("@rokucommunity/brs/package.json")), "bin", "cli.js");

// `body` is BrightScript that fills `result`; `m.top` stands in for AppState.
function run(body) {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-"));
    try {
        const main = path.join(directory, "main.brs");
        fs.writeFileSync(main, `sub Main()
    m.top = { currentScreen: "loading", screenData: {}, exitRequested: false }
    m.navigationHistory = []
    m.saved = { connection: "https://demo.example", token: "token", catalog: "saved catalog" }
    result = {}
${body}
    print "RESULT " + FormatJson(result)
end sub
`);
        // The headless runner has no roRegistrySection or cachefs:/, so stand
        // in for the calls that forgetting makes.
        const registry = path.join(directory, "registry.brs");
        fs.writeFileSync(registry, `function Swarm_Registry_LoadConnection()
    return { demo: true, swarmId: "demo" }
end function
sub Swarm_Registry_ClearConnection()
    m.saved.Delete("connection")
end sub
sub Swarm_Registry_ClearAuthToken()
    m.saved.Delete("token")
end sub
sub Swarm_CatalogStore_Forget()
    m.saved.Delete("catalog")
end sub
`);
        const output = execFileSync(process.execPath, [brs,
            registry,
            path.join(staging, "components", "app", "AppState.brs"),
            path.join(staging, "source", "Demo.brs"),
            main], { encoding: "utf8" });
        const line = output.split("\n").find((text) => text.startsWith("RESULT "));
        assert.ok(line, `BrightScript printed no result:\n${output}`);
        return JSON.parse(line.slice("RESULT ".length));
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

test("Back returns to the previous screen, or exits when there is none", () => {
    const cases = [
        { label: "library opened at startup", screens: ["catalog"], shows: "catalog", exits: true },
        { label: "first screen at startup", screens: ["dashboard"], shows: "dashboard", exits: true },
        { label: "settings over the library", screens: ["catalog", "settings"], shows: "catalog", exits: false },
    ];
    for (const { label, screens, shows, exits } of cases) {
        const pushes = screens.map((screen) => `    pushScreen({ screen: "${screen}" })`).join("\n");
        const result = run(`${pushes}
    popScreen()
    result = { screen: m.top.currentScreen, exits: m.top.exitRequested }`);
        assert.deepStrictEqual(result, { screen: shows, exits }, label);
    }
});

test("forgetting the server clears it and leaves only the first screen", () => {
    const result = run(`    pushScreen({ screen: "catalog" })
    pushScreen({ screen: "settings" })
    m.top.serverBaseUrl = "https://demo.example"
    m.top.serverFingerprint = "fingerprint"
    m.top.serverName = "SWARM Demo"
    m.top.authToken = "token"
    m.top.httpCaPem = "pem"
    m.top.mediaLibrary = { holds: true, callFunc: sub(name, params)
        if name = "libraryClear" then m.holds = false
    end sub }
    forgetServer({ message: "Removed." })
    result.saved = m.saved.Keys()
    result.memory = [m.top.serverBaseUrl, m.top.serverFingerprint, m.top.serverName, m.top.authToken, m.top.httpCaPem]
    result.holdslibrary = m.top.mediaLibrary.holds
    result.stopsmedia = m.top.stopMediaRequested
    result.screen = m.top.currentScreen
    result.message = m.top.notification.message
    popScreen()
    result.afterback = { screen: m.top.currentScreen, exits: m.top.exitRequested }`);
    assert.deepStrictEqual(result, {
        saved: [],
        memory: ["", "", "", "", ""],
        holdslibrary: false,
        stopsmedia: true,
        screen: "dashboard",
        message: "Removed.",
        afterback: { screen: "dashboard", exits: true },
    });
});

test("the demo is asked for again soon, then less often, and at once when the network returns", () => {
    const result = run(`    retry = Swarm_Demo_NewRetry()
    checked = []
    for second = 1 to 100
        if Swarm_Demo_RetryTick(retry, true) then checked.Push(second)
    end for
    result.checked = checked
    Swarm_Demo_RetryTick(retry, false)
    result.back = Swarm_Demo_RetryTick(retry, true)
    result.next = Swarm_Demo_RetryTick(retry, true)`);
    assert.deepStrictEqual(result, { checked: [1, 3, 7, 15, 31, 61, 91], back: true, next: true });
});
