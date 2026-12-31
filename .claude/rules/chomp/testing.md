<!-- Managed by Chomp. Generated from Chomp's policy registry; do not edit. Chomp checks this file before and after every run and discards edits. Put repository-specific rules in other files. -->

# Chomp rules: Testing

## Keep tests few, behavioural and lasting

The number of tests in this repository does not grow without a reason: one in, one out.

- **Modify before adding.** Search the existing test files and cases first, and update or extend them for the new behaviour. Never create a test file when one for that area exists. Remove or merge the tests your change makes redundant.
- **Test behaviour, not implementation.** Test through public interfaces and observable results. Do not test private methods, simple getters and setters, constants, defaults, types, pass-throughs, language or framework behaviour, or mock calls that mirror the code. Do not write tests that read source code, docs, HTML, CSS, workflow YAML or Markdown to assert on their text, tests that pin copy, colours or pixel sizes, or tests asserting that something removed is gone.
- **Combine by parameters.** Write one test per behaviour and put its variations in one table of labelled cases (`subTest`, `it.each`, `[Theory]`).
- **Keep to a small budget.** One or two boundary cases are enough; never list permutations. Prove each behaviour at the lowest layer that can, and do not assert it again at another layer.
- **Justify every new test.** For each one you add, write a line under Changes: `New test: <name>: <the regression that no existing test would catch>`. If you cannot name that regression, do not add the test.

Per-issue review suites (such as those under `tests/adversarial/`) are temporary evidence for one issue and are always deleted when it is delivered. When one finds a real defect, the case that guards the fix goes into the repository's own tests that CI runs.

## No desktop apps or installed browsers

Never launch a desktop application or the machine's installed browser: no `open` or `open -a`, no binaries under `/Applications` (such as Google Chrome, Microsoft Edge, Safari or Firefox), no Playwright `channel: 'chrome'` or `'msedge'`, and no `executablePath` or `executable_path` that points at an installed browser. Your run is sandboxed and cannot show windows, so such an app crashes and leaves a crash dialog on the user's screen. For browser checks use only the test framework's own headless browser (for example Playwright's bundled Chromium). If that browser is not installed and cannot be installed inside the checkout, do not work around it: report the check as unavailable with blocker `machine`, naming the missing browser.

## Run validation once and wait for its result

Run only the tests that cover your change: the files, classes or cases for the code you touched. Do not run the repository's full test suite; Chomp runs it once before delivery and sends back what the change broke, or, where the repository leaves it to CI, its CI runs it. Outside a Chomp run, run the full suite once, before you push.

Run validation commands in the foreground and keep at most one test or build invocation active per checkout. If a tool reports that a command is still running, wait for that invocation and read its exit status and complete diagnostic output; do not start another copy, a narrower overlapping suite, or a rerun just to obtain output. Capture both stdout and stderr once without filtering away failures. Fix the reported cause before retrying a failed check. Repeat a successful check only after relevant code changes or new evidence requires it. Independent work in different checkouts may proceed separately.

Parallelism inside that one invocation is wanted: decide how to run the tests in this order.

1. Use the project's own documented parallel test command if it has one.
2. Otherwise use the test tool's built-in parallel option if it is already available.
3. Otherwise run the tests normally. Do not install a dependency or build a custom runner just for this.
4. Use about half the machine's cores, or fewer when other work is running.
5. Run tests serially when they share ports, databases, files or other global state.
6. If a test fails in a parallel run, rerun only that test by itself, once. This is an explicit exception to the limits on reruns above. If it then passes, report it as a parallel-only failure and do not change product code to fix it.
