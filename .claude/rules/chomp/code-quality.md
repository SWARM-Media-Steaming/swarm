<!-- Managed by Chomp. Generated from Chomp's policy registry; do not edit. Chomp checks this file before and after every run and discards edits. Put repository-specific rules in other files. -->

# Chomp rules: Code Quality

## Never commit generated build output

If building or testing generates files (target/, node_modules/, dist/, build/, caches, compiled output) that the repository's .gitignore does not already cover, add the matching .gitignore entries as part of your change, and never commit generated output. If such output is already tracked, remove it from tracking with `git rm -r --cached`.

Reuse the repository's usual build output locations when building or testing. Avoid per-issue or per-suite output folders such as `obj/issue-123`.
