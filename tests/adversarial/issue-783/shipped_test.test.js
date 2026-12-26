const assert = require("node:assert/strict");
const test = require("node:test");
const { rokuTestsPass } = require("./roku_library");

// "A key press changes the focus of at most two tiles, however many shelves
// there are." The Roku tests must fail if the page goes back to what the issue
// describes: "sets the focus state of all genre buttons and all tiles on each
// key press".
test("the Roku tests notice when every key press updates every tile again", async () => {
    assert.equal(await rokuTestsPass(), true, "catalog.test.js fails as shipped");
    assert.equal(await rokuTestsPass("applyFocus", `
    for each id in orderedShelfIds()
        shelfTiles = m.shelves[id].tiles
        for i = 0 to shelfTiles.Count() - 1
            shelfTiles[i].isFocused = m.focusZone = id and i = m.itemIndex
        end for
    end for`), false,
    "catalog.test.js still passes although each key press sets the focus of every tile on every shelf");
});
