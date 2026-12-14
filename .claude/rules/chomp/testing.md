<!-- Managed by Chomp. Generated from Chomp's policy registry; do not edit. Chomp checks this file before and after every run and discards edits. Put repository-specific rules in other files. -->

# Chomp rules: Testing

## No desktop apps or installed browsers

Never launch a desktop application or the machine's installed browser: no `open` or `open -a`, no binaries under `/Applications` (such as Google Chrome, Microsoft Edge, Safari or Firefox), no Playwright `channel: 'chrome'` or `'msedge'`, and no `executablePath` or `executable_path` that points at an installed browser. Your run is sandboxed and cannot show windows, so such an app crashes and leaves a crash dialog on the user's screen. For browser checks use only the test framework's own headless browser (for example Playwright's bundled Chromium). If that browser is not installed and cannot be installed inside the checkout, do not work around it: report the check as unavailable with blocker `machine`, naming the missing browser.

## Run validation once and wait for its result

Run validation commands in the foreground and keep at most one test or build invocation active per checkout. If a tool reports that a command is still running, wait for that invocation and read its exit status and complete diagnostic output; do not start another copy, a narrower overlapping suite, or a rerun just to obtain output. Capture both stdout and stderr once without filtering away failures. Fix the reported cause before retrying a failed check. Repeat a successful check only after relevant code changes or new evidence requires it. Independent work in different checkouts may proceed separately.
