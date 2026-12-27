const assert = require("node:assert/strict");
const test = require("node:test");
const { rokuTestsPass } = require("./roku_library");

// "Shelf contents and order match today's for movies, shows and music, with and
// without a genre filter." Each case puts one shelf in the wrong order; the Roku
// tests must fail. They cannot while the test catalog is already in rating order,
// date order and library order at once, or a shelf is never filled.
// MediaLibrary decides what each shelf holds, so the wrong order is put there.
const cases = [
    ["Recently Added movies listed by rating", `m.bundle.recentMovies = m.bundle.moviesTop`],
    ["Recently Added shows listed by rating", `m.bundle.recentShows = m.bundle.showGroups`],
    ["Recently Added artists listed as Top Rated", `m.bundle.recentArtists = m.bundle.artistGroups`],
    ["genre shelf movies left in library order", `for each stored in m.bundle.movieGenreShelves : stored.items.Sort() : end for`],
];

test("the Roku tests notice a shelf in the wrong order", { concurrency: 2 }, async (t) => {
    await Promise.all(cases.map(([label, code]) => t.test(label, async () => {
        assert.equal(await rokuTestsPass("libraryPage", `    ${code}`, "components/app/MediaLibrary.bs"), false, `catalog.test.js still passes with ${label}`);
    })));
});
