<!-- Managed by Chomp. Generated from Chomp's policy registry; do not edit. Chomp checks this file before and after every run and discards edits. Put repository-specific rules in other files. -->

# Chomp rules: Testing

## Run validation once and wait for its result

Run validation commands in the foreground and keep at most one test or build invocation active per checkout. If a tool reports that a command is still running, wait for that invocation and read its exit status and complete diagnostic output; do not start another copy, a narrower overlapping suite, or a rerun just to obtain output. Capture both stdout and stderr once without filtering away failures. Fix the reported cause before retrying a failed check. Repeat a successful check only after relevant code changes or new evidence requires it. Independent work in different checkouts may proceed separately.
