const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { roku } = require("./roku_library");

// "A key press changes the focus of at most two tiles, however many shelves
// there are." The Roku tests must fail if the page goes back to what the issue
// describes: "sets the focus state of all genre buttons and all tiles on each
// key press".
test("the Roku tests notice when every key press updates every tile again", () => {
    const copy = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-783-"));
    // Inside a test run, node would skip the tests of a nested one.
    const { NODE_TEST_CONTEXT, ...env } = process.env;
    const node = (...args) => spawnSync(process.execPath, args, { cwd: copy, encoding: "utf8", env });
    try {
        for (const name of ["src", "tests", "package.json", "bsconfig.json"]) {
            fs.cpSync(path.join(roku, name), path.join(copy, name), { recursive: true });
        }
        fs.symlinkSync(path.join(roku, "node_modules"), path.join(copy, "node_modules"));
        const build = () => {
            const built = node("node_modules/brighterscript/dist/cli.js", "--project", "bsconfig.json");
            assert.equal(built.status, 0, built.stdout + built.stderr);
        };
        build();
        const asShipped = node("--test", "tests/catalog.test.js");
        assert.equal(asShipped.status, 0, asShipped.stdout);
        assert.match(asShipped.stdout, /pass [1-9]/);

        const screen = path.join(copy, "src/components/screens/BrowseScreen.bs");
        const source = fs.readFileSync(screen, "utf8");
        const start = /^sub applyFocus\(\)\r?\n/m;
        assert.match(source, start);
        fs.writeFileSync(screen, source.replace(start, (line) => `${line}
    for each id in orderedShelfIds()
        shelfTiles = m.shelves[id].tiles
        for i = 0 to shelfTiles.Count() - 1
            shelfTiles[i].isFocused = m.focusZone = id and i = m.itemIndex
        end for
    end for
`));
        build();
        assert.notEqual(node("--test", "tests/catalog.test.js").status, 0,
            "catalog.test.js still passes although each key press sets the focus of every tile on every shelf");
    } finally {
        fs.rmSync(copy, { recursive: true, force: true });
    }
});
