const assert = require("node:assert/strict");
const test = require("node:test");
const { rokuTestsPass } = require("./roku_library");

// "Shelf contents and order match today's for movies, shows and music, with and
// without a genre filter." Each case puts one shelf in the wrong order; the Roku
// tests must fail. They cannot while the test catalog is already in rating order,
// date order and library order at once, or a shelf is never filled.
const cases = [
    ["Recently Added movies listed by rating", `if shelfId = "recent" and kind = "movie" then items = m.moviesTop`],
    ["Recently Added shows listed by rating", `if shelfId = "recent" and kind = "show" then items = m.showGroups`],
    ["Recently Added artists listed as Top Rated", `if shelfId = "recent" and kind = "artist" then items = m.artistGroups`],
    ["genre shelf movies left in library order", `if Left(shelfId, 10) = "genreShelf" and kind = "movie" then items.SortBy("catalog_index")`],
];

test("the Roku tests notice a shelf in the wrong order", { concurrency: 2 }, async (t) => {
    await Promise.all(cases.map(([label, code]) => t.test(label, async () => {
        assert.equal(await rokuTestsPass("buildPortraitShelf", `    ${code}`), false, `catalog.test.js still passes with ${label}`);
    })));
});
