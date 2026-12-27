const assert = require("node:assert/strict");
const test = require("node:test");
const { films, literal, run } = require("./roku_library");

// "Change only the tile or button that lost focus and the one that gained it.
// Reposition a shelf only when it scrolls or a preview opens or closes."
test("a key press writes to two controls at most and moves a shelf only when it scrolls", async () => {
    const steps = [
        { label: "top bar to genres", key: "down", controls: 2, moved: false },
        { label: "genres to a shelf", key: "down", controls: 2, moved: false },
        ...Array.from({ length: 5 }, () => ({ label: "along a shelf", key: "right", controls: 2, moved: false })),
        { label: "past the edge", key: "right", controls: 2, moved: true },
        { label: "back along it", key: "left", controls: 2, moved: false },
        { label: "to the next shelf", key: "down", controls: 2, moved: false },
        { label: "preview opens", preview: "{ shelfId: \"top\", index: 0, shift: 0, extraWidth: 90 }", controls: 0, moved: true },
        { label: "preview closes", preview: "invalid", controls: 0, moved: true },
        { label: "up to the top bar", key: "back", controls: 2, moved: false },
    ];
    const { seen } = await run(`
    mount(bundleOf(${literal(films)}, "one"), {})
    result.seen = []
${steps.map(({ key, preview }) => `
    ' Mark every control; whatever is written to loses its mark.
    controls = [m.searchBtn, m.moviesBtn, m.showsBtn, m.musicBtn, m.clearSearchBtn, m.buzzBtn]
    controls.Append(m.genreChips)
    tiles = []
    for each id in orderedShelfIds()
        tiles.Append(m.shelves[id].tiles)
    end for
    controls.Append(tiles)
    for each control in controls
        control.isFocused = "marked"
    end for
    for each tile in tiles
        tile.translation = "marked"
    end for
    ${key ? `press(["${key}"])` : `applyShelfPreview(${preview})`}
    written = 0
    for each control in controls
        if type(control.isFocused) = "roBoolean" or type(control.isFocused) = "Boolean" then written = written + 1
    end for
    moved = false
    for each tile in tiles
        if type(tile.translation) = "roArray" then moved = true
    end for
    result.seen.Push([written, moved])`).join("")}`);
    steps.forEach(({ label, controls, moved }, i) => assert.deepEqual(seen[i], [controls, moved], label));
});

// "Results for an older search never replace newer ones."
test("a late answer to an older search, or one left behind, changes nothing", async () => {
    const result = await run(`
    mount(bundleOf(${literal(films)}, "one"), {})
    before = titles()
    search("odd")
    search("even")
    answer(m.searches[0])
    result.waiting = titles()
    answer(m.searches[1])
    result.newer = titles()
    answer(m.searches[0])
    result.late = titles()
    search("odd")
    press(["right", "OK"])
    answer(m.searches[2])
    result.tab = FormatJson(titles()) = FormatJson(before)
    result.searches = m.searches.Count()`);
    assert.deepEqual(result.waiting, []);
    assert.ok(result.newer.length > 0 && result.newer.every((title) => title.startsWith("even")));
    assert.deepEqual(result.late, result.newer);
    assert.deepEqual([result.tab, result.searches], [true, 3]);
});
