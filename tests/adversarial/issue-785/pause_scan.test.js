// Issue #785: "Pressing pause does not scan the library."
// Runs the real Roku player and MediaLibrary, and counts the titles and shows
// looked at while the Pause key is handled.
const assert = require("node:assert/strict");
const test = require("node:test");
const { PlayerHarness } = require("../../../clients/tv-roku/tests/player_harness");

const episode = (show, number) => ({
    kind: "episode", entry_key: `${show} ${number}`, fingerprint: `${show} ${number}`, title: `${show} ${number}`,
    show_title: show, season: 1, episode: number, duration_secs: 1800,
});
const playing = episode("Loki", 1);
const library = [playing, episode("Loki", 2)];
for (let i = 0; i < 300; i++) {
    library.push({ kind: "movie", entry_key: `m${i}`, fingerprint: `m${i}`, title: `Film ${i}` }, episode(`Show ${i}`, 1));
}

function lookedAt(harness, action) {
    const seen = new Set();
    const bundle = harness.libraryM.get("bundle");
    const items = [...bundle.get("entries"), ...bundle.get("showGroups")];
    for (const item of items) {
        const get = item.get;
        item.get = function (name) {
            seen.add(item);
            return get.call(this, name);
        };
    }
    action();
    for (const item of items) delete item.get;
    return seen.size;
}

const cases = [
    { label: "as soon as the episode plays", before: () => {} },
    { label: "once the episode has played for a while", before: (h) => h.position(60) },
    {
        label: "a second time",
        before: (h) => {
            h.position(60);
            h.key("play");
            h.key("play");
            h.state("playing");
        },
    },
];

for (const { label, before } of cases) {
    test(`pressing pause does not scan the library: ${label}`, () => {
        const harness = new PlayerHarness({ entry: playing, catalog: library });
        harness.start();
        harness.completeNegotiation({ mode: "direct", path: "/media/one", sessionId: "one" });
        harness.state("playing");
        before(harness);
        const count = lookedAt(harness, () => harness.key("play"));
        assert.equal(harness.field("pauseOverlay", "visible"), true);
        // Room for the show being watched and the ten suggestions.
        assert.ok(count < 50, `pausing looked at ${count} of the library's 602 titles and 301 shows`);
    });
}
