"use strict";
// Links that open one title: the real MainScene and MediaLibrary through
// brs_eval.js. Only the screens, the registry and the platform are stubbed.
const assert = require("node:assert/strict");
const test = require("node:test");
const { Interpreter, AA, Node, fromJson } = require("./brs_eval");

const movie = (title, year, more = {}) => ({ kind: "movie", entry_key: title, fingerprint: `f-${title}`.toLowerCase(), title, year, ...more });
const episode = (season, number, more = {}) => ({ kind: "episode", entry_key: `s${season}e${number}`, fingerprint: `f-s${season}e${number}`, title: "Part", show_title: "Caminandes", season, episode: number, ...more });
const EPISODES = [episode(1, 1), episode(1, 2), episode(2, 1)];
const ENTRIES = [
    movie("Big Buck Bunny: Making of", 2008, { extra_type: "featurette" }),
    movie("Big Buck Bunny", 2008), movie("Spring", 2019), movie("Spring", 1947, { entry_key: "Old Spring" }),
    ...EPISODES,
];

// SWARM with a library (unless loaded is false) and what each title's saved
// state is.
function openSwarm({ connected = true, loaded = true, screen = "catalog", watch = {} } = {}) {
    const interp = new Interpreter();
    for (const file of ["source/CatalogGrouping.bs", "source/CatalogCards.bs", "source/QuickAccess.bs", "source/DeepLinks.bs", "components/app/MediaLibrary.bs", "components/app/MainScene.bs"]) interp.loadFile(file);
    const states = fromJson(watch);
    interp.defineNative("Swarm.Registry.WatchLookup", () => states);
    interp.defineNative("Swarm.Registry.FindWatchState", (all, fingerprint) => all.get(fingerprint));
    interp.defineNative("Swarm.Registry.GetWatchState", (fingerprint) => states.get(fingerprint));
    interp.defineNative("Swarm.Registry.LoadSettings", () => new AA());
    interp.defineNative("Swarm.CatalogStore.FamilyKey", () => "off");

    const library = new AA();
    interp.callByName("libraryClear", [], library);
    const fill = () => library.set("bundle", fromJson({ entries: ENTRIES, showGroups: [{ title: "Caminandes", episodes: EPISODES }], server: "den", family: "off", thumbprint: "" }));
    if (loaded) fill();

    const appState = new Node(interp, "AppState");
    for (const [name, value] of Object.entries({ currentScreen: screen, serverBaseUrl: connected ? "http://den" : "", serverFingerprint: connected ? "den" : "", mediaLibrary: new Node(interp, "MediaLibrary"), libraryShown: loaded })) appState.fields.set(name, value);
    const shown = new Node(interp, "Group");
    const container = new Node(interp, "Group");
    container.children.push(shown);
    const opened = [];
    interp.onCallFunc = (target, name, args) => {
        if (target.type === "MediaLibrary") return interp.callByName(name, args, library);
        opened.push(target === shown ? [name] : [name, ...args]);
        if (name === "pushScreen") appState.fields.set("currentScreen", args[0].get("screen"));
        return null;
    };
    const top = new Node(interp, "MainScene");
    const beacons = [];
    top.brsMethods = { signalbeacon: (name) => beacons.push(name) };
    const timer = new Node(interp, "Timer");
    const m = new AA();
    for (const [name, value] of Object.entries({ top, appState, screenContainer: container, settleTimer: timer })) m.set(name, value);
    const settle = () => interp.callByName("onSettled", [], m);
    return {
        opened, beacons, appState, fill, settle,
        link: (contentId, mediaType) => {
            top.fields.set("deepLink", interp.callByName("Swarm.DeepLinks.FromArguments", [fromJson({ contentId, mediaType })], null));
            interp.callByName("onDeepLink", [], m);
            settle();
        },
        plays: () => {
            const [name, params] = opened.at(-1) || [];
            if (name !== "pushScreen" || params.get("screen") !== "player") return null;
            return [params.get("data").get("entry").get("entry_key"), params.get("data").get("resumePositionSecs")];
        },
    };
}

test("a link plays its title from the saved position", () => {
    const watch = { "f-big buck bunny": { positionSecs: 90, watched: false, updatedAt: 1 }, "f-s1e2": { positionSecs: 40, watched: false, updatedAt: 1 }, "f-spring": { positionSecs: 400, watched: true, updatedAt: 1 } };
    const cases = [
        ["big-buck-bunny", "movie", ["Big Buck Bunny", 90]],
        ["demo.big-buck-bunny-2008", "movie", ["Big Buck Bunny", 90]],
        ["f-big buck bunny", "tvSpecial", ["Big Buck Bunny", 90]],
        ["spring-1947", "movie", ["Old Spring", 0]],
        ["spring-2019", "movie", ["Spring", 0]],
        ["caminandes.s1e2", "episode", ["s1e2", 40]],
        ["Caminandes.S2E1", "episode", ["s2e1", 0]],
        ["f-s2e1", "episode", ["s2e1", 0]],
    ];
    for (const [contentId, mediaType, plays] of cases) {
        const swarm = openSwarm({ watch });
        swarm.link(contentId, mediaType);
        assert.deepEqual(swarm.plays(), plays, contentId);
        assert.deepEqual(swarm.beacons, [], "launched once the picture is on");
    }
});

test("a link to a show plays the next episode to watch", () => {
    const seen = (watched, updatedAt, positionSecs = 30) => ({ positionSecs, watched, updatedAt });
    const cases = [
        ["never watched", {}, ["s1e1", 0]],
        ["in the middle of one", { "f-s1e1": seen(true, 1), "f-s1e2": seen(false, 2) }, ["s1e2", 30]],
        ["finished the season", { "f-s1e1": seen(true, 1), "f-s1e2": seen(true, 2) }, ["s2e1", 0]],
        ["went back to an earlier one", { "f-s1e1": seen(false, 9), "f-s1e2": seen(true, 2) }, ["s1e1", 30]],
        ["finished everything", { "f-s2e1": seen(true, 3) }, ["s2e1", 0]],
    ];
    for (const [label, watch, plays] of cases) {
        const swarm = openSwarm({ watch });
        swarm.link("caminandes", "series");
        assert.deepEqual(swarm.plays(), plays, label);
    }
});

test("a link to a season opens the show there", () => {
    for (const contentId of ["caminandes.s2", "f-s2e1"]) {
        const swarm = openSwarm();
        swarm.link(contentId, "season");
        const [name, params] = swarm.opened.at(-1);
        assert.deepEqual([name, params.get("screen"), params.get("data").get("focusEpisodeFingerprint")], ["pushScreen", "seasons", "f-s2e1"], contentId);
    }
});

test("a link to nothing in this library opens the library", () => {
    for (const [contentId, mediaType] of [["big-buck", "movie"], ["caminandes.s9e9", "episode"], ["big-buck-bunny", "episode"], ["caminandes", "podcast"], ["...", "movie"]]) {
        const swarm = openSwarm({ screen: "settings" });
        swarm.link(contentId, mediaType);
        assert.deepEqual(swarm.opened.map(([name]) => name), ["openLibrary"], contentId);
        assert.deepEqual(swarm.beacons, ["AppLaunchComplete"]);
    }
    const swarm = openSwarm();
    swarm.link("", "movie");
    assert.deepEqual(swarm.opened, []);
});

test("a link waits for the library, and ends what is playing first", () => {
    const swarm = openSwarm({ loaded: false, screen: "loading" });
    swarm.link("spring-2019", "movie");
    assert.deepEqual([swarm.opened, swarm.beacons], [[], []]);
    swarm.appState.fields.set("currentScreen", "catalog");
    swarm.settle();
    assert.deepEqual(swarm.opened, []);
    swarm.fill();
    swarm.settle();
    assert.deepEqual(swarm.plays(), ["Spring", 0]);

    swarm.link("big-buck-bunny", "movie");
    assert.deepEqual(swarm.opened.slice(-2).map(([name]) => name), ["closePlayer", "pushScreen"]);
    assert.deepEqual(swarm.plays(), ["Big Buck Bunny", 0]);
});

test("without a server, only a link to the demo connects by itself", () => {
    const own = openSwarm({ connected: false, loaded: false, screen: "dashboard" });
    own.link("big-buck-bunny", "movie");
    assert.deepEqual(own.opened, []);
    assert.deepEqual(own.beacons, ["AppLaunchComplete"], "the code is on screen");

    const demo = openSwarm({ connected: false, loaded: false, screen: "dashboard" });
    demo.link("demo.big-buck-bunny", "movie");
    assert.deepEqual(demo.opened, [["openDemo"]]);
});
