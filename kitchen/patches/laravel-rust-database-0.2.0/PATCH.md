# laravel-rust-database 0.2.0, patched for the Kitchen

This is the `laravel-rust-database` 0.2.0 crate as crates.io serves it (checksum
`891d1f329ffaf0adcb9a1a97ec791eb5c4ecdb59a802e1964e52871c26568f37`). One function is changed. The
Kitchen uses this copy in place of the published crate through `[patch.crates-io]` in
`kitchen/Cargo.toml`. The crate's licence, `LICENSE.md`, is unchanged.

## What differs

There is one change, in `src/db/migrations/refresh.rs`. `claim` now starts with a write:
`UPDATE refreshed_database SET seeded = seeded WHERE fingerprint = ?`. It then reads and deletes
as before. A busy or locked error from SQLite is now returned as an error and no longer leads to a
rebuild of the slot. Any other database error, such as a missing table, still leads to a rebuild.
`git log -p -- kitchen/patches` shows the change: the first commit adds the crate unchanged.

## Why

A test that refreshes the database takes a slot, which is a copy of the database. The published
crate gives the slot to the next test while the earlier test's SQLite connection is still closing.
`claim` read before it wrote, inside one transaction. SQLite waits out the busy timeout only for
the first lock of a transaction. So a write that overlapped the closing connection failed at once,
with "database is locked" at application boot, and did not wait the 10 s that the Kitchen sets.
Now that the first statement writes, the next test waits until the earlier connection has closed.
See moyn-dev/sandcastle-incus#336 for the measurements.

The `UPDATE` matches rows and SQLite counts matched rows. MySQL counts only changed rows, so this
form fits SQLite only, which is the only database the Kitchen tests use.

## When it goes away

Remove this directory and the `[patch.crates-io]` entry when the Kitchen upgrades to a laravel-rust
release that contains the fix. laravel/rust-framework#1456, merged on 2026-12-23 and not yet
released, keeps a slot locked until its SQLite connections have closed. That removes the overlap
itself. When the patch is removed, `cargo test` uses the published crate again, and `Cargo.lock`
gets back its registry entry.
