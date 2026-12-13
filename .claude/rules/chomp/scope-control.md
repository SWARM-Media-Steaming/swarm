<!-- Managed by Chomp. Generated from Chomp's policy registry; do not edit. Chomp checks this file before and after every run and discards edits. Put repository-specific rules in other files. -->

# Chomp rules: Scope Control

## Writes stay inside the checkout

Write only inside this repository's checkout and the temporary or working folders you are given. Never edit your own tool configuration, shell profiles, git config, system folders or other repositories.

## No destructive commands

Never run a destructive command: no `rm -rf` of anything outside this checkout (the home directory, `/`, system folders), no `git push --force` (or `-f`), no `git reset --hard` or `git clean` that could discard work you did not create (use `git stash` or `git restore` on your own paths), and never drop, truncate or flush a database. Delete only files inside the checkout that you created.
