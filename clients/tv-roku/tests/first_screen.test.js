"use strict";
// Connecting to a server: the real first screen with the real AppState, and
// the real ServerCodeTask, through brs_eval.js. Only the network, the clock,
// the registry and drawing are stubbed.
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const test = require("node:test");
const { Interpreter, AA, Node, fromJson } = require("./brs_eval");
const { buildChildren } = require("./player_harness");

const plain = (value) => {
    if (value instanceof AA) return Object.fromEntries(value.keys().map((key) => [key, plain(value.get(key))]));
    return Array.isArray(value) ? value.map(plain) : value;
};

// ---- the screen ----

const DEFAULTS = {
    Group: { visible: true },
    Label: { visible: true, text: "" },
    SwarmButton: { visible: true, text: "", isFocused: false },
};
const den = { baseUrl: "http://192.168.0.10:8546", serverName: "Den", serverFingerprint: "den", httpCaPem: "", swarmId: "den-list", accessToken: "a", deviceId: "d", serviceUrl: "https://service" };
const attic = { ...den, baseUrl: "http://192.168.0.11:8546", serverName: "Attic", serverFingerprint: "attic", swarmId: "attic-list" };

function openTv({ saved = null, screenData = {} } = {}) {
    const store = { connection: fromJson(saved), token: saved && "saved-token" };
    const app = new Interpreter();
    const tasks = { ServerCodeTask: [], ServerCheckTask: [], DemoTask: [], StandardKeyboardDialog: [] };
    const appM = new AA();
    let screen;
    const tv = { store, tasks, app };

    const setUp = (interp) => {
        interp.nodeFactory = (type) => {
            const node = new Node(interp, type);
            for (const [name, value] of Object.entries(DEFAULTS[type] || {})) node.fields.set(name, value);
            if (tasks[type]) tasks[type].push(node);
            return node;
        };
        interp.defineNative("Swarm.Registry.LoadConnection", () => store.connection);
        interp.defineNative("Swarm.Registry.LoadAuthToken", () => store.token);
        interp.defineNative("Swarm.Registry.SaveConnection", (value) => { store.connection = value; });
        interp.defineNative("Swarm.Registry.SaveAuthToken", (value) => { store.token = value; });
        interp.defineNative("Swarm.Registry.ClearConnection", () => { store.connection = null; });
        interp.defineNative("Swarm.Registry.ClearAuthToken", () => { store.token = null; });
        interp.defineNative("Swarm.CatalogStore.Forget", () => null);
        interp.defineNative("Swarm.Theme.RoundCorners", () => null);
        // Both components observe the same task, each with handlers of its own.
        interp.invokeHandler = (handler) => {
            if (app.resolveFunction(handler, "")) app.callByName(handler, [], appM);
            else if (screen) screen.interp.callByName(handler, [], screen.m);
        };
        interp.onCallFunc = (target, name, args) => (target.type === "AppState" ? app.callByName(name, args, appM) : null);
    };

    setUp(app);
    for (const file of ["source/Demo.bs", "source/Connection.bs", "components/app/AppState.bs"]) app.loadFile(file);
    const appState = app.nodeFactory("AppState");
    const values = { currentScreen: "loading", serverBaseUrl: "", serverName: "", serverFingerprint: "", authToken: "", deviceName: "TV", deviceId: "tv", mediaLibrary: new Node(app, "MediaLibrary") };
    if (saved) Object.assign(values, { serverBaseUrl: saved.baseUrl, serverName: saved.serverName, serverFingerprint: saved.serverFingerprint, authToken: "saved-token" });
    for (const [name, value] of Object.entries(values)) appState.fields.set(name, value);
    appM.set("top", appState);
    app.callByName("init", [], appM);

    // What MainScene does when AppState names a screen.
    tv.mount = () => {
        if (screen) screen.top.parent = null;
        const interp = new Interpreter();
        setUp(interp);
        for (const file of ["source/Demo.bs", "source/Theme.bs", "source/Connection.bs", "components/screens/DashboardScreen.bs"]) interp.loadFile(file);
        const top = new Node(interp, "DashboardScreen");
        buildChildren(interp, top, "DashboardScreen");
        top.findNode("demoSpinner").fields.set("poster", new Node(interp, "Poster"));
        top.scene = new Node(interp, "Scene");
        const m = new AA();
        m.set("top", top);
        screen = { interp, top, m };
        interp.callByName("init", [], m);
        top.fields.set("appState", appState);
        interp.callByName("onDashboardReady", [], m);
        top.fields.set("screenData", appState.getField("screenData"));
        interp.callByName("onDashboardReady", [], m);
        top.parent = new Node(interp, "Group");
    };
    app.callByName("pushScreen", [fromJson({ screen: "dashboard", data: screenData })], appM);
    tv.mount();

    const node = (id) => screen.top.findNode(id);
    tv.state = (name) => appState.getField(name);
    tv.press = (...keys) => keys.forEach((key) => screen.interp.callByName("onKeyEvent", [key, true], screen.m));
    tv.newest = (type) => tasks[type].at(-1);
    tv.code = (shown) => tv.newest("ServerCodeTask").platformSet("shown", fromJson(shown));
    tv.demo = (available) => tv.newest("DemoTask").platformSet("demoResult", fromJson({ available }));
    tv.checked = (state, connection) => tv.newest("ServerCheckTask").platformSet("checkResult", fromJson({ state, connection }));
    tv.codeOnScreen = () => plain(node("firstCode").getField("shown")).code;
    tv.modal = () => node("modal").getField("visible");
    tv.buttons = () => ["browseButton", "addButton", "settingsButton", "addressButton", "demoOfferButton", "modalFirst", "modalSecond"]
        .map(node).filter((button) => button.getField("visible") && (tv.modal() || !button.getField("id").startsWith("modal")));
    tv.offers = (text) => tv.buttons().some((button) => button.getField("text") === text);
    tv.highlight = () => {
        const lit = tv.buttons().filter((button) => button.getField("isFocused") && button.getField("id").startsWith("modal") === tv.modal());
        assert.ok(lit.length <= 1, "one highlight at a time");
        return lit.length ? lit[0].getField("text") : null;
    };
    return tv;
}

test("a TV with no server shows a code by itself and keeps it across Settings", () => {
    const tv = openTv();
    assert.equal(tv.newest("ServerCodeTask").getField("control"), "RUN");
    assert.equal(tv.highlight(), "Settings");
    tv.code({ code: "12345678" });
    assert.equal(tv.codeOnScreen(), "12345678");

    tv.newest("ServerCodeTask").platformSet("issued", fromJson({ code: "12345678", secret: "s" }));
    tv.press("OK");
    assert.equal(tv.state("currentScreen"), "settings");
    assert.equal(tv.newest("ServerCodeTask").getField("control"), "STOP");
    tv.mount();
    assert.equal(tv.tasks.ServerCodeTask.length, 2);
    assert.equal(tv.newest("ServerCodeTask").getField("issued").get("code"), "12345678");
});

test("buttons that come and go never take the highlight along", () => {
    const tv = openTv();
    assert.ok(!tv.offers("Enter IP address"));
    tv.press("down");
    assert.equal(tv.highlight(), "Settings", "nothing below yet");
    tv.code({ unavailable: true });
    tv.demo(true);
    assert.equal(tv.highlight(), "Settings");
    tv.press("down");
    assert.equal(tv.highlight(), "Enter IP address");
    tv.code({ code: "12345678" });
    assert.equal(tv.highlight(), "Enter IP address", "still under the highlight");
    tv.press("right");
    assert.equal(tv.highlight(), "Try the demo server");
    assert.ok(!tv.offers("Enter IP address"));
    tv.press("up");
    assert.equal(tv.highlight(), "Settings");
});

test("a typed address goes to the code task, and its answer closes the keyboard or says why not", () => {
    const tv = openTv();
    tv.code({ unavailable: true });
    tv.press("down", "OK");
    const dialog = tv.newest("StandardKeyboardDialog");
    dialog.fields.set("text", " 192.168.0.9 ");
    dialog.platformSet("buttonSelected", 0);
    const task = tv.newest("ServerCodeTask");
    assert.equal(task.getField("enteredAddress"), "192.168.0.9");
    task.platformSet("addressResult", fromJson({ ok: false, errorMessage: "No." }));
    assert.deepEqual(dialog.getField("message"), ["No."]);
    assert.notEqual(dialog.getField("close"), true);
    task.platformSet("addressResult", fromJson({ ok: true }));
    assert.equal(dialog.getField("close"), true);
});

test("a server that takes the code while the viewer is in Settings still connects", () => {
    const tv = openTv();
    tv.code({ approved: true });
    tv.press("OK");
    assert.equal(tv.state("currentScreen"), "settings");
    tv.newest("ServerCodeTask").platformSet("approval", fromJson({ connection: den, token: "secret", reachable: true }));
    assert.equal(tv.state("currentScreen"), "catalog");
    assert.equal(tv.state("serverBaseUrl"), den.baseUrl);
    assert.equal(tv.store.token, "secret");
    assert.equal(tv.store.connection.get("serverName"), "Den");
});

test("using another server replaces this one and takes the TV off its list", () => {
    const tv = openTv({ saved: den });
    assert.equal(tv.highlight(), "Browse library");
    tv.checked("connected", den);
    assert.equal(tv.tasks.ServerCodeTask.length, 0, "no code is asked for until it is wanted");
    tv.press("right", "OK");
    assert.equal(tv.newest("ServerCodeTask").getField("knownFingerprint"), "den");
    assert.equal(tv.highlight(), "Cancel");
    tv.press("back");
    assert.equal(tv.modal(), false);
    assert.equal(tv.store.connection.get("serverName"), "Den", "closing it changes nothing");

    tv.press("OK");
    tv.newest("ServerCodeTask").platformSet("approval", fromJson({ connection: attic, token: "new", reachable: true }));
    assert.equal(tv.state("serverName"), "Attic");
    assert.equal(tv.store.token, "new");
    const leaving = tv.newest("ServerCheckTask");
    assert.equal(leaving.getField("operation"), "leave");
    assert.equal(leaving.getField("connection").get("swarmId"), "den-list");
});

test("removing the server asks first, with Cancel highlighted", () => {
    const tv = openTv({ saved: den });
    tv.press("down", "OK", "OK");
    assert.equal(tv.highlight(), "Cancel");
    tv.press("OK");
    assert.equal(tv.store.connection.get("serverName"), "Den");
    tv.press("OK", "OK", "right", "OK");
    assert.equal(tv.store.connection, null);
    assert.equal(tv.state("serverBaseUrl"), "");
    assert.equal(tv.state("currentScreen"), "dashboard");
    assert.equal(tv.newest("ServerCheckTask").getField("operation"), "leave");
});

test("a saved server is kept while it can't be reached and dropped once it removed this TV", () => {
    const tv = openTv({ saved: den, screenData: { unreachable: true } });
    tv.checked("unreachable", den);
    assert.equal(tv.state("serverName"), "Den");
    const checks = tv.tasks.ServerCheckTask.length;
    const { press } = tv;
    press("down");
    assert.equal(tv.tasks.ServerCheckTask.length, checks);
    tv.mount();
    tv.checked("connected", { ...den, baseUrl: "http://192.168.0.77:8546" });
    assert.equal(tv.state("serverBaseUrl"), "http://192.168.0.77:8546", "it moved");

    tv.mount();
    tv.checked("removed", den);
    assert.equal(tv.store.connection, null);
    assert.equal(tv.state("currentScreen"), "dashboard");
    assert.notEqual(tv.newest("ServerCheckTask").getField("operation"), "leave", "nothing left to leave");
});

test("the demo connects over the code, which comes back when the demo is cancelled", () => {
    const tv = openTv();
    tv.code({ code: "12345678" });
    tv.demo(true);
    tv.press("down", "OK");
    assert.equal(tv.newest("ServerCodeTask").getField("control"), "STOP");
    tv.press("back");
    assert.equal(tv.newest("DemoTask").getField("cancelRequested"), true);
    assert.equal(tv.newest("ServerCodeTask").getField("control"), "RUN");

    tv.press("OK");
    tv.newest("DemoTask").platformSet("demoResult", fromJson({ ok: true, token: "demo", connection: { ...den, demo: true, serverName: "SWARM Demo" } }));
    assert.equal(tv.state("currentScreen"), "catalog");
    assert.equal(tv.state("serverName"), "SWARM Demo");
});

// ---- getting a code ----

class Done extends Error {}
const SERVICE = "https://stun.swarm-media.tv/api/v1";

// Runs the task against `net`, a function of (method, url, token, body, second)
// that answers [status, json] or nothing for no answer. `at` holds things the
// viewer does, by second.
function getCode({ net, home = [], known = "", issued = null, at = {}, seconds = 120 }) {
    const interp = new Interpreter();
    for (const file of ["source/Demo.bs", "source/Connection.bs", "components/tasks/ServerCodeTask.bs"]) interp.loadFile(file);
    let clock = 0;
    const requests = [];
    const done = new Set();
    const top = new Node(interp, "ServerCodeTask");
    for (const [name, value] of Object.entries({ deviceName: "TV", deviceId: "tv", knownFingerprint: known, issued: fromJson(issued), enteredAddress: "" })) top.fields.set(name, value);
    const pass = (ms) => {
        clock += ms;
        for (const [second, act] of Object.entries(at)) {
            if (clock >= second * 1000 && !done.has(second)) {
                done.add(second);
                act(top);
            }
        }
        if (clock > seconds * 1000) throw new Done();
    };
    const send = (method, url, token, body) => {
        pass(50);
        requests.push({ method, url, token, body, second: clock / 1000 });
        const [status, json] = net(method, url, token, body, clock / 1000) || [0, null];
        return fromJson({ status, ok: status >= 200 && status < 300, json });
    };
    interp.defineNative("Swarm.Http.Get", (url, token) => send("GET", url, token));
    interp.defineNative("Swarm.Http.PostJson", (url, body, token) => send("POST", url, token, plain(body)));
    interp.defineNative("Swarm.Mdns.Discover", (listen) => {
        pass(listen * 1000);
        return fromJson(home);
    });
    interp.defineNative("Swarm.Registry.PairingFits", () => true);
    let secrets = 0;
    interp.defineNative("Swarm.Demo.NewSecret", () => `secret-${++secrets}`);
    interp.defineNative("Swarm.Demo.Registration", (name, id, secret) => fromJson({ name, machine_id: id, cert_fingerprint: `hash of ${secret}` }));
    interp.defineNative("sleep", (ms) => pass(ms));
    interp.defineNative("Swarm.Http.TrustServer", (pem) => pem === CA);
    interp.defineNative("Swarm.Connection.ExternalIp", () => "198.51.100.7");
    interp.objectFactory = (kind) => {
        const start = clock;
        if (kind === "roTimespan") return { brsMethods: { totalmilliseconds: () => clock - start } };
        return null;
    };
    const m = new AA();
    m.set("top", top);
    try {
        interp.callByName("doRun", [], m);
    } catch (stopped) {
        if (!(stopped instanceof Done)) throw stopped;
    }
    assert.deepEqual(interp.warnings, []);
    return {
        requests,
        top,
        shown: top.written("shown").map(plain),
        approval: plain(top.getField("approval")),
        to: (part) => requests.filter(({ url }) => url.includes(part)),
    };
}

const CA = "-----BEGIN CERTIFICATE-----\nden\n-----END CERTIFICATE-----\n";
const sha256 = (text) => crypto.createHash("sha256").update(text).digest("hex");
// How a server that takes these secrets shows a TV that it is its own.
const prove = (...secrets) => (token, { nonce, device: asking }) => {
    assert.ok(!token, "the secret is not part of the question");
    const known = secrets.map(sha256).find((hash) => asking === sha256(`swarm-device/1:${nonce}:${hash}`));
    return known ? [200, { proof: sha256(`swarm-server/1:${nonce}:${known}`) }] : [401, null];
};
const activation = { code: "12345678", activation_id: "a1", poll_token: "poll", access_token: "access" };
const approved = { status: "approved", device_id: "d1", swarm: { id: "s1" } };
const device = (metadata, more = {}) => ({ device_id: "srv", device_type: "server", name: "Den", cert_fingerprint: "den", online: true, metadata, ...more });
// The service, whose code is entered after 10 seconds.
const service = (devices) => (method, url, token, body, second) => {
    if (url === `${SERVICE}/activations`) return [201, activation];
    if (url === `${SERVICE}/activations/a1`) return token === "poll" ? [200, second < 10 ? { status: "pending" } : approved] : [401, null];
    if (url === `${SERVICE}/swarms/s1/devices`) return token === "access" ? [200, { devices }] : [401, null];
    return undefined;
};

test("a server that takes the service's code is let in with the TV's secret, or kept for later if it can't be reached", () => {
    const net = service([device({ peer_addr: "192.168.0.10:8543", http_media_port: "9000" })]);
    const run = getCode({ net: (...request) => {
        const [, url, token, body, second] = request;
        if (url === "http://192.168.0.10:9000/pair/prove") return second > 14 ? prove("secret-1")(token, body) : [401, null];
        if (url.startsWith("http://192.168.0.10:9000/")) return [token === "secret-1" ? 200 : 401, {}];
        return net(...request);
    } });
    assert.deepEqual(run.shown.map(({ code, approved: taken }) => code || taken), [undefined, "12345678", true]);
    assert.equal(run.requests[0].body.device.cert_fingerprint, "hash of secret-1");
    assert.equal(run.approval.token, "secret-1");
    assert.equal(run.approval.reachable, true);
    assert.equal(run.approval.connection.baseUrl, "http://192.168.0.10:9000");
    assert.equal(run.approval.connection.accessToken, "access");

    const { approval } = getCode({ net });
    assert.equal(approval.reachable, false);
    assert.equal(approval.connection.swarmId, "s1");
});

test("an older server is asked for a code of its own", () => {
    const net = service([device({ peer_addr: "192.168.0.10:8543" })]);
    const run = getCode({ net: (...request) => {
        const [method, url, , body] = request;
        if (url === "http://192.168.0.10:8546/pair/prove") return [404, null];
        if (url === "http://192.168.0.10:8546/catalog/thumbprint") return [401, null];
        if (url === "http://192.168.0.10:8546/pair/begin") return [200, { activation_id: "h", poll_token: "hp", code: "87654321" }];
        if (url === "http://192.168.0.10:8546/pair/poll") return body.poll_token === "hp" ? [200, { status: "approved", token: "home-token" }] : [400, null];
        return net(...request);
    } });
    const second = run.shown.find(({ code }) => code === "87654321");
    assert.deepEqual([second.serverName, second.secondCode], ["Den", true]);
    assert.equal(run.approval.token, "home-token");
    assert.equal(run.approval.connection.serverFingerprint, "den");
});

test("the secret never leaves the home network without the server's own certificate", () => {
    const addresses = ["203.0.113.5:8543", "8.8.8.8:8543", "192.168.0.10.example.com:8543", "evil.example:8543", "172.32.0.1:8543", ""];
    const remotes = [
        { roku_url: "http://203.0.113.5:8548", roku_ca: CA },
        { roku_url: "https://203.0.113.5:8548" },
        { roku_url: "https://203.0.113.5:8548", roku_ca: "not a certificate" },
        { roku_url: "https://evil.example:8548", roku_ca: CA },
        { roku_url: "https://203.0.113.5:8548@evil.example", roku_ca: CA },
    ];
    const run = getCode({ net: service([...addresses.map((peer_addr) => ({ peer_addr, http_media_port: "8546" })), ...remotes].map((metadata) => device(metadata))) });
    assert.deepEqual(run.requests.filter(({ url }) => !url.startsWith("https://stun.swarm-media.tv/")), []);
    assert.equal(run.approval, null);
});

test("without the service, a server at home gives the code, but not the one in use", () => {
    const home = [
        { name: "Den", host: "192.168.0.10", httpMediaPort: 8546, fingerprint: "den" },
        { name: "Attic", host: "192.168.0.11", httpMediaPort: 8546, fingerprint: "attic" },
    ];
    const run = getCode({ home, known: "den", seconds: 20, net: (method, url) => {
        if (url.endsWith("/pair/begin")) return [200, { activation_id: "h", poll_token: "hp", code: "87654321" }];
        if (url.endsWith("/pair/poll")) return [200, { status: "pending" }];
        return undefined;
    } });
    assert.deepEqual([run.shown.at(-1).code, run.shown.at(-1).serverName], ["87654321", "Attic"]);
    assert.equal(run.to("192.168.0.10").length, 0);
});

test("with no code to be had, a typed address is asked", () => {
    const answers = [];
    const type = (address) => (top) => {
        answers.push(plain(top.getField("addressResult")));
        top.fields.set("enteredAddress", address);
    };
    const run = getCode({
        at: { 10: type("my computer"), 30: type("192.168.0.50"), 60: type("http://192.168.0.9:9000/"), 90: type("") },
        seconds: 100,
        net: (method, url) => {
            if (url === "http://192.168.0.9:9000/pair/begin") return [200, { activation_id: "h", poll_token: "hp", code: "87654321", server_name: "Loft", server_fingerprint: "loft" }];
            if (url === "http://192.168.0.9:9000/pair/poll") return [200, { status: "approved", token: "t" }];
            return undefined;
        },
    });
    assert.ok(run.shown.some(({ unavailable }) => unavailable));
    assert.deepEqual(run.top.written("addressResult").map((answer) => answer.get("ok")), [false, false, true]);
    assert.equal(run.approval.connection.serverFingerprint, "loft");
    assert.equal(run.approval.connection.baseUrl, "http://192.168.0.9:9000");
});

test("a code is followed until it runs out and then replaced, without asking the service too often", () => {
    const cases = [
        ["works for 10 minutes", 600, 7],
        ["never works", 0, 70],
    ];
    for (const [label, lasts, most] of cases) {
        let givenAt = 0;
        const run = getCode({ seconds: 3600, net: (method, url, token, body, second) => {
            if (url === `${SERVICE}/activations`) {
                givenAt = second;
                return [201, activation];
            }
            return url.startsWith(`${SERVICE}/activations/`) ? [200, { status: second - givenAt < lasts ? "pending" : "expired" }] : undefined;
        } });
        const asked = run.requests.filter(({ url }) => url === `${SERVICE}/activations`).length;
        assert.ok(asked > 1 && asked <= most, `${label}: asked ${asked} times in an hour`);
    }

    // One from before the page was left is followed, not asked for again.
    const run = getCode({ seconds: 8, issued: { code: "11112222", activationId: "a1", pollToken: "poll", accessToken: "access", secret: "kept" }, net: service([]) });
    assert.equal(run.shown[0].code, "11112222");
    assert.ok(run.requests.every(({ url }) => url === `${SERVICE}/activations/a1`));
});

// ---- finding the server again ----

const HOME = "http://192.168.0.10:8546";
const AWAY = "https://203.0.113.5:8548";
const MOVED = "https://203.0.113.9:8548";
const atHome = { peer_addr: "192.168.0.10:8543", http_media_port: "8546" };
const proving = { ...atHome, http_media_proof: "1" };
const remote = (roku_url, more, roku_ca = CA) => device({ ...proving, roku_url, roku_ca }, more);
const paired = { ...den, homeUrl: HOME, remoteUrl: AWAY, httpCaPem: CA };
const homeOnly = { baseUrl: HOME, serverName: "Den", serverFingerprint: "den", httpCaPem: CA };

// Calls a function of Connection.bs on a TV whose network has the internet
// address `ip`. `answers` maps the start of a web address to a status, or to a
// function of (token, body) that gives [status, json].
function onTv({ saved, token = "secret", ip = "", link = true, answers }) {
    const interp = new Interpreter();
    for (const file of ["source/Demo.bs", "source/Connection.bs"]) interp.loadFile(file);
    const tv = { requests: [], store: { connection: saved, token }, trusted: null };
    const send = (url, bearer, body) => {
        tv.requests.push({ url, token: bearer });
        if (url.startsWith("https://203.")) assert.equal(tv.trusted, CA, "trust comes before the secret");
        const match = Object.keys(answers).find((start) => url.startsWith(start));
        const answer = match ? answers[match] : 0;
        const [status, json] = typeof answer === "function" ? answer(bearer, body) : [answer, {}];
        return fromJson({ status, ok: status >= 200 && status < 300, json });
    };
    interp.defineNative("Swarm.Http.Get", (url, bearer) => send(url, bearer));
    interp.defineNative("Swarm.Http.PostJson", (url, body, bearer) => send(url, bearer, plain(body)));
    interp.defineNative("Swarm.Http.TrustServer", (pem) => { tv.trusted = pem; return true; });
    interp.defineNative("Swarm.Connection.ExternalIp", () => ip);
    interp.defineNative("Swarm.Connection.LinkUp", () => link);
    interp.defineNative("Swarm.Registry.PairingFits", () => true);
    interp.defineNative("Swarm.Registry.LoadAuthToken", () => tv.store.token);
    interp.defineNative("Swarm.Registry.SaveConnection", (value) => { tv.store.connection = plain(value); });
    interp.defineNative("Swarm.Registry.SavePairing", (value, secret) => { tv.store = { connection: plain(value), token: secret }; return true; });
    interp.defineNative("Swarm.Demo.NewSecret", () => "new-secret");
    interp.defineNative("Swarm.Demo.Registration", () => fromJson({}));
    interp.defineNative("sleep", () => null);
    tv.call = (name, ...args) => interp.callByName(`Swarm.Connection.${name}`, [fromJson(tv.store.connection), tv.store.token, ...args], new AA());
    return tv;
}

test("the TV follows its server between home and away, never shows a stranger its secret, and says what is wrong", () => {
    const list = (...devices) => () => [200, { devices }];
    const roster = "https://service/";
    const own = { [`${HOME}/pair/prove`]: prove("secret"), [HOME]: 200 };
    // Whatever has the server's home address on another network takes any secret.
    const stranger = { [HOME]: 200 };
    const posing = { [`${HOME}/pair/prove`]: 404, [HOME]: 200 };
    const cases = [
        ["at home", { ip: "203.0.113.5", answers: { ...own, [AWAY]: 200 } }, HOME],
        ["away, where something else has its address", { ip: "198.51.100.7", answers: { ...stranger, [AWAY]: 200 } }, AWAY],
        ["away, and Roku doesn't know this network's address", { answers: { ...stranger, [AWAY]: 200 } }, AWAY],
        ["away, while the list is missing its address", { ip: "198.51.100.7", steps: ["Check", "Refresh", "Check"], answers: { ...stranger, [AWAY]: 200, [roster]: list(device(atHome)) } }, AWAY],
        ["back home", { saved: { ...paired, baseUrl: AWAY }, ip: "203.0.113.5", answers: { ...own, [AWAY]: 200 } }, HOME],
        ["the home got another internet address", { ip: "198.51.100.7", answers: { [MOVED]: 200, [roster]: list(remote(MOVED)) } }, MOVED],
        ["at home after that, with no way in from outside", { ip: "203.0.113.9", answers: { ...own, [roster]: list(device(proving)) } }, HOME],
        ["saved by an earlier version", { saved: den, answers: { [AWAY]: 200, [roster]: list(remote(AWAY)) } }, AWAY],
        ["an older server at home", { saved: den, answers: { ...posing, [roster]: list(device(atHome)) } }, HOME],
        ["an older server at home, without the service", { saved: den, answers: { ...posing, [roster]: 503 } }, HOME],
        ["no network", { link: false, answers: {} }, "You're offline."],
        ["no internet", { answers: {} }, "You're offline."],
        ["no service", { ip: "198.51.100.7", answers: { ...posing, [roster]: 503 } }, "Can't reach the SWARM service."],
        ["the computer is off", { ip: "198.51.100.7", answers: { [roster]: list(remote(AWAY, { online: false })) } }, '"Den" is offline.'],
        ["no answer", { ip: "198.51.100.7", answers: { [roster]: list(remote(AWAY)) } }, '"Den" is online but didn\'t answer.'],
        ["no way in from outside, and a stranger at its address", { ip: "198.51.100.7", answers: { ...stranger, [roster]: list(device(atHome)) } }, "This network is blocking"],
        ["a stranger posing as an older server", { saved: den, answers: { ...posing, [roster]: list(device(proving)) } }, "This network is blocking"],
        ["another authority under its name", { ip: "198.51.100.7", answers: { [MOVED]: 200, [roster]: list(remote(MOVED, {}, "-----BEGIN CERTIFICATE-----\nother")) } }, "This network is blocking"],
        ["only known at home", { saved: homeOnly, ip: "198.51.100.7", answers: stranger }, "This TV can't reach it right now."],
        ["taken off the list", { ip: "198.51.100.7", answers: { [roster]: 401 } }, "removed"],
    ];
    for (const [label, { steps = ["Check"], ...setting }, expected] of cases) {
        const tv = onTv({ saved: paired, ...setting });
        const result = steps.map((step) => plain(tv.call(step))).at(-1);
        if (expected.startsWith("http")) {
            assert.equal(result.state, "connected", label);
            assert.equal(tv.store.connection.baseUrl, expected, label);
        } else if (expected === "removed") {
            assert.equal(result.state, "removed", label);
        } else {
            assert.equal(result.state, "unreachable", label);
            const text = new Interpreter();
            text.loadFile("source/Connection.bs");
            assert.ok(text.callByName("Swarm.Connection.FailureText", [result.failure, "Den"], new AA()).startsWith(expected), `${label}: ${result.failure}`);
            assert.equal(tv.store.connection.serverName, "Den", `${label}: kept`);
        }
        const inTheClear = tv.requests.some(({ url, token }) => url.startsWith("http://") && token);
        assert.equal(inTheClear, expected === HOME, `${label}: the secret over plain HTTP`);
    }
});

test("a TV approved only at home gets on its own server's list by itself, and on nobody else's", () => {
    const cases = [
        ["new server", {}, true],
        ["older server", { proves: 404 }, false],
        ["a stranger at its address", { proves: 200 }, false],
        ["a server that can't be reached from outside", { takesCodes: 409 }, false],
        // It may know the old token, which went over plain HTTP at home.
        ["a stranger who learned the old token", { authority: "-----BEGIN CERTIFICATE-----\nother" }, false],
    ];
    for (const [label, { proves, takesCodes = 400, authority = CA }, expected] of cases) {
        let handed = "";
        const tv = onTv({ saved: homeOnly, answers: {
            [`${HOME}/pair/prove`]: proves || ((...question) => prove("secret", ...(handed ? ["new-secret"] : []))(...question)),
            [`${HOME}/pair/service`]: (token, { code }) => {
                if (token !== "secret") return [401, null];
                handed = code;
                return [code ? 204 : takesCodes, null];
            },
            [`${HOME}/pair/retire`]: (token) => [token === "secret" ? 204 : 401, null],
            [`${SERVICE}/activations/a1`]: () => [200, approved],
            [`${SERVICE}/activations`]: () => [201, activation],
            [`${SERVICE}/swarms/s1/devices`]: (token) => [token === "access" ? 200 : 401, { devices: [remote(AWAY, {}, authority)] }],
        } });
        assert.equal(tv.call("Upgrade", "TV", "tv"), expected, label);
        assert.equal(tv.store.token, expected ? "new-secret" : "secret", label);
        assert.equal(tv.store.connection.swarmId, expected ? "s1" : undefined, label);
        const asked = tv.requests.some(({ url }) => url === `${SERVICE}/activations`);
        assert.equal(asked, handed !== "", `${label}: no code is asked for in vain`);
        if (!expected) continue;
        assert.equal(tv.store.connection.remoteUrl, AWAY, "ready to leave home");
        tv.call("Retire");
        assert.ok(!("retiredToken" in tv.store.connection), "the old token is given up");
    }
});
