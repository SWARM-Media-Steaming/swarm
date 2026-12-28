"use strict";
// The real first screen through brs_eval.js. Only the network tasks, timers and
// drawing are stubbed.
const assert = require("node:assert/strict");
const test = require("node:test");
const { Interpreter, AA, Node, fromJson } = require("./brs_eval");
const { buildChildren } = require("./player_harness");

const DEFAULTS = {
    Group: { visible: true },
    Label: { visible: true, text: "" },
    SwarmButton: { text: "", isFocused: false },
};
const den = { name: "Den", host: "192.0.2.10", httpMediaPort: 8546, httpMediaTlsPort: 8547, fingerprint: "den" };
const attic = { ...den, name: "Attic", host: "192.0.2.11", fingerprint: "attic" };

function open() {
    const interp = new Interpreter();
    interp.defineNative("Swarm.Theme.RoundCorners", () => null);
    for (const file of ["source/Demo.bs", "components/screens/DashboardScreen.bs"]) interp.loadFile(file);
    const tasks = { MdnsDiscoveryTask: [], PairingTask: [], DemoTask: [] };
    interp.nodeFactory = (type) => {
        const node = new Node(interp, type);
        for (const [name, value] of Object.entries(DEFAULTS[type] || {})) node.fields.set(name, value);
        if (tasks[type]) tasks[type].push(node);
        return node;
    };
    const m = new AA();
    interp.invokeHandler = (handler) => interp.callByName(handler, [], m);
    const top = new Node(interp, "DashboardScreen");
    buildChildren(interp, top, "DashboardScreen");
    top.findNode("demoSpinner").fields.set("poster", new Node(interp, "Poster"));
    top.parent = new Node(interp, "Group");
    m.set("top", top);
    interp.callByName("init", [], m);
    const appState = interp.nodeFactory("AppState");
    for (const [name, value] of Object.entries({ serverBaseUrl: "", serverName: "", serverFingerprint: "", deviceName: "TV", deviceId: "tv" })) appState.fields.set(name, value);
    top.fields.set("appState", appState);
    interp.callByName("onAppStateSet", [], m);

    const text = (id) => top.findNode(id).getField("text");
    return {
        tasks,
        found: (...servers) => {
            tasks.MdnsDiscoveryTask.at(-1).platformSet("discoveredServers", fromJson(servers));
        },
        pairing: (state) => {
            tasks.PairingTask.at(-1).platformSet("pairingState", fromJson(state));
        },
        lookAgain: () => {
            assert.equal(top.findNode("lookAgainTimer").getField("control"), "start");
            top.findNode("lookAgainTimer").platformSet("fire", null);
        },
        press: (key) => interp.callByName("onKeyEvent", [key, true], m),
        code: () => (top.findNode("pairingOverlay").getField("visible") ? text("pairingCode") : null),
    };
}

test("the first screen shows the code of the one server at home, and a new one when it runs out", () => {
    const screen = open();
    screen.found();
    assert.equal(screen.code(), null, "nothing found yet");
    screen.lookAgain();
    screen.found(den);
    assert.equal(screen.tasks.PairingTask.at(-1).getField("baseUrl"), "http://192.0.2.10:8546");
    screen.pairing({ status: "waiting", code: "12345678" });
    assert.equal(screen.code(), "1234  5678");

    screen.pairing({ status: "expired" });
    screen.pairing({ status: "waiting", code: "87654321" });
    assert.equal(screen.code(), "8765  4321");

    screen.press("back");
    screen.found(den);
    assert.equal(screen.code(), null, "Back leads to the list and stays there");
});

test("with two servers at home the viewer chooses whose code to show", () => {
    const screen = open();
    screen.found(attic, den);
    assert.equal(screen.code(), null);
    screen.press("down");
    screen.press("OK");
    screen.pairing({ status: "waiting", code: "12345678" });
    assert.equal(screen.tasks.PairingTask.at(-1).getField("baseUrl"), "http://192.0.2.11:8546");
    assert.equal(screen.code(), "1234  5678");
});
