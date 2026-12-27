const assert = require("node:assert/strict");
const test = require("node:test");
const { films, literal, run } = require("./roku_library");

// "Focus is still right after a tab switch, a genre filter, a search, an updated
// catalog and coming back from another screen."
// The viewer stood on a search result. Back from there goes up to the Search
// button. It must not leave the library while the results are being regrouped.
test("Back from a search result stays in the library, also before the results are redrawn", async () => {
    const cases = [
        { label: "results on screen", change: "" },
        { label: "returned from a title", change: `press(["OK"]) : mount(bundle, m.top.appState.screenData)` },
        { label: "library updated", change: `useCatalogBundle(bundleOf(${literal(films)}, "two"), focusSpot())` },
    ];
    const { seen } = await run(`
    result.seen = []
${cases.map(({ change }) => `
    bundle = bundleOf(${literal(films)}, "one")
    mount(bundle, {})
    search("even")
    answer(m.searchTask)
    press(["down", "right", "right"])
    onResult = m.focusZone + m.itemIndex.ToStr()
    ${change.split(" : ").join("\n    ")}
    press(["back"])
    left = false
    for each name in m.top.appState.called
        if name = "popScreen" then left = true
    end for
    result.seen.Push({ onresult: onResult, left: left })`).join("")}`);
    cases.forEach(({ label }, i) => assert.deepEqual(seen[i], { onresult: "movieResults2", left: false }, label));
});
