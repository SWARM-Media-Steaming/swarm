# Database migrations

**A migration must work while the previous version of the server is still
running.** A deploy starts the new server, which applies the schema, before the
old one stops, and both use the same database for a short while.

- Add tables and columns. A new column is nullable or has a default, so inserts
  from the old version still succeed.
- Do not rename, drop or retype anything the running version reads or writes,
  and do not add a constraint its writes can break.
- To remove or reshape something, ship it in two releases: first stop using it,
  then drop it in a later deploy.
- Avoid statements that lock a busy table for long.

The same rule covers the startup schema in [`../src/db.rs`](../src/db.rs), which
runs these files on every start, so each one must also be safe to run again.
