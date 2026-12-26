const assert = require("node:assert/strict");
const test = require("node:test");
const { literal, run } = require("./roku_library");

// Twelve genres, G0 the largest. Six buttons fit on screen.
const catalog = Array.from({ length: 12 }, (_, g) => Array.from({ length: 13 - g }, (_, i) => ({
    kind: "movie", entry_key: `k${g}-${i}`, fingerprint: `f${g}-${i}`, title: `Film ${g}-${i}`, genres: [`G${g}`],
}))).flat();
const mounted = `
    bundle = bundleOf(${literal(catalog)}, "one")
    mount(bundle, {})
    press(["down"])`;

// "Change only the tile or button that lost focus and the one that gained it."
test("Left and Right move focus from one genre button to the next", async () => {
    const steps = [["right", "G1"], ["right", "G2"], ["left", "G1"]];
    const { seen } = await run(`${mounted}
    result.seen = []
${steps.map(([key]) => `
    press(["${key}"])
    focused = []
    for each chip in m.genreChips
        if chip.isFocused then focused.Push(chip.text)
    end for
    result.seen.Push(focused)`).join("")}`);
    assert.deepEqual(seen, steps.map(([, genre]) => [genre]));
});

// "Focus is still right after a tab switch, a genre filter, a search, an updated
// catalog and coming back from another screen."
// The ninth genre is only on screen once the row has scrolled.
test("the focused genre button is on screen after the viewer comes back to it", async () => {
    const cases = [
        ["the genre's films, then Back", `press(["OK"])\n    mount(bundle, m.top.appState.screenData)`],
        ["another tab and back", `press(["back", "right", "OK", "left", "OK", "down"])`],
        ["an updated library", `useCatalogBundle(bundleOf(${literal(catalog)}, "two"), focusSpot())`],
    ];
    const { seen } = await run(`
    result.seen = []
${cases.map(([, change]) => `${mounted}
    press(["right", "right", "right", "right", "right", "right", "right", "right"])
    ${change}
    left = m.genreRow.translation[0] + m.focused.translation[0]
    result.seen.Push({ button: m.focused.text, onscreen: left >= 43 and left + m.focused.buttonWidth <= 1237 })`).join("")}`);
    cases.forEach(([label], i) => assert.deepEqual(seen[i], { button: "G8", onscreen: true }, label));
});
