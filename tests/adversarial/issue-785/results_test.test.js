// Issue #785, Automated tests: "Results match today's for extras, next episode
// (including the end of a season and of a show), suggestions, and the grid with
// a genre and with a search."
// Each case makes MediaLibrary give a wrong answer in a copy of the Roku project.
// The project's own tests must then fail. The app itself is right today.
const assert = require("node:assert/strict");
const { execFile, execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const roku = path.resolve(__dirname, "../../../clients/tv-roku");
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "swarm-roku-785-"));
process.on("exit", () => fs.rmSync(scratch, { recursive: true, force: true }));
let modules = path.join(roku, "node_modules");
if (!fs.existsSync(path.join(modules, ".package-lock.json"))) {
    const tools = path.join(scratch, "tools");
    fs.mkdirSync(tools);
    for (const name of ["package.json", "package-lock.json"]) fs.copyFileSync(path.join(roku, name), path.join(tools, name));
    execFileSync("npm", ["ci", "--no-audit", "--no-fund"], { cwd: tools, stdio: "inherit" });
    modules = path.join(tools, "node_modules");
}

// Runs the Roku tests in a copy with `code` at the start of a library function.
async function rokuTests(functionName, code) {
    // The tests find the project by its place in the repository.
    const copy = path.join(fs.mkdtempSync(path.join(scratch, "copy-")), "clients/tv-roku");
    // Inside a test run, node would skip the tests of a nested one.
    const { NODE_TEST_CONTEXT, ...env } = process.env;
    const node = (...args) => new Promise((resolve) => {
        execFile(process.execPath, args, { cwd: copy, env, maxBuffer: 1e8 }, (error, stdout, stderr) => resolve({ ok: !error, output: stdout + stderr }));
    });
    for (const name of ["src", "tests", "package.json", "bsconfig.json"]) {
        fs.cpSync(path.join(roku, name), path.join(copy, name), { recursive: true });
    }
    fs.symlinkSync(modules, path.join(copy, "node_modules"));
    if (functionName) {
        const file = path.join(copy, "src/components/app/MediaLibrary.bs");
        const source = fs.readFileSync(file, "utf8");
        const start = new RegExp(`^(?:sub|function) ${functionName}\\(.*\\r?\\n`, "m");
        assert.match(source, start);
        fs.writeFileSync(file, source.replace(start, (line) => `${line}${code}\n`));
    }
    const built = await node("node_modules/brighterscript/dist/cli.js", "--project", "bsconfig.json");
    assert.ok(built.ok, built.output);
    const tests = fs.readdirSync(path.join(copy, "tests")).filter((name) => name.endsWith(".test.js")).map((name) => `tests/${name}`);
    const result = await node("--test", "--test-concurrency=4", ...tests);
    assert.match(result.output, /tests [1-9]/, result.output);
    return result;
}

const without = (value, key) => `
    changed = {}
    for each name in ${value}
        if name <> "${key}" then changed[name] = ${value}[name]
    end for`;
const cases = [
    ["a film lists every film's extras", "libraryExtras", `
    if m.bundle <> invalid
        for each extra in m.bundle.entries
            if extra.extra_type <> invalid then extra.parent_entry_key = params.key
        end for
    end if`],
    ["suggestions ignore the year", "libraryRank", `${without("current", "year")}
    current = changed`],
    ["suggestions ignore the rating", "libraryRank", `${without("candidate", "community_rating")}
    candidate = changed`],
    ["the show being watched is suggested", "librarySuggest", `${without("params.entry", "show_title")}
    params = { entry: changed }`],
];

test("the Roku tests notice a wrong answer from the library", async (t) => {
    const shipped = await rokuTests();
    assert.ok(shipped.ok, `the Roku tests fail as shipped:\n${shipped.output}`);
    for (const [label, functionName, code] of cases) {
        await t.test(label, async () => {
            const { ok, output } = await rokuTests(functionName, code);
            assert.equal(ok, false, `the Roku tests still pass when ${label}`);
            // A crash would say nothing about what the tests check.
            assert.doesNotMatch(output, /BrsRuntimeError|Member function|Type Mismatch|printed no result/);
        });
    }
});
