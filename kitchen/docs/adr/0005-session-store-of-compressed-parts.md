# ADR-0005: Archived sessions are read from a store of compressed parts beside the tar

Date: 2026-12-21. Status: accepted, for #519 (part 2).

An archive is the Box's tar, compressed with zstd as one stream. Every read of
an archived session decompressed that stream from its start (`archives::read_tar`)
until it reached the session's file, and then up to the page. So a page cost
more the later its session was in the tar and the deeper the page was in the
session. An agent that pages through a long session decompressed the archive
again for every page. The issue's yardstick is the last page of the largest
session in the largest archive (B-55's, 21 MB compressed).

## Measurement

`tests/archive_reads.rs` is an ignored test that builds a synthetic archive the
size of B-55's and times each read seven times after one warm-up run:

```sh
cd kitchen && cargo test --release --test archive_reads -- --ignored --nocapture
```

The archive is the same on every run. It has 49 files, 152 MB raw and 21 MB
compressed at zstd level 3, as a delete stores it: 40 Claude Code sessions of
0.6 MB, 6 Codex sessions of 2.5 MB, an agy conversation of 3,011 steps, a T3
database of 12 MB with 22 threads, and last in the tar the largest session,
a Claude Code transcript of 95 MB. The lines have the shape of what the agents
write (prompts, thinking, tool calls, long tool results, ids and timestamps).
The text repeats lines as tool output does, so the tar compresses 7 to 1.

The machine was an AMD Ryzen 9 5950X (32 threads, 125 GB) in an Incus container
on a Kitchen Box, with other agents at a load of 11 to 19. The storage is the
framework's local disk driver (the test's fake disk is a local directory),
which is what the Kitchen deploys. The two codes were measured in turn, two
rounds each, so both saw the same load. The table gives the median of seven
runs per round.

| Read | Before (f24eb849) | After |
| --- | --- | --- |
| Largest session, first page (`detail::chunk`, offset 0) | 71.1 / 61.7 ms | 12.9 / 13.0 ms |
| Largest session, last page (`detail::chunk`, size − 512 KiB) | 110.9 / 102.0 ms | 13.2 / 13.0 ms |
| Largest session, first 512 KiB (`member_range`) | 29.0 / 29.7 ms | 0.7 / 0.6 ms |
| Largest session, last 512 KiB (`member_range`) | 79.0 / 86.2 ms | 0.5 / 0.4 ms |
| Largest session, its end (`archives::transcript`, 8 MB) | 273.5 / 282.1 ms | 202.5 / 195.1 ms |
| First session in the tar, first page | 13.4 / 13.6 ms | 13.0 / 12.8 ms |
| Codex session, first page | 33.7 / 35.2 ms | 17.6 / 17.4 ms |
| agy conversation, first page | 31.7 / 35.1 ms | 11.1 / 10.0 ms |
| agy conversation, last page | 26.7 / 37.4 ms | 6.0 / 5.8 ms |
| T3 thread, first page | 144.0 / 157.2 ms | 100.4 / 103.1 ms |
| T3 thread, last page | 128.1 / 128.5 ms | 95.7 / 94.3 ms |
| Index of the archive (`index::run`, once) | 1.6 / 3.2 s | 3.3 / 3.3 s |
| Stored | 21.9 MB | 21.9 MB + 22.9 MB |

Before, the last page took 1.6 to 1.7 times the first page and 8 times the
first page of the first session in the tar. After, the last page of the largest
session takes what its first page takes, 13.0 ms, which is also what the first
session's first page takes. The store's read is 0.4 to 0.7 ms of that. The rest
is parsing and redacting 512 KiB of lines, which is the same for every page.

A T3 page and an agy page still read their whole database, because `t3::read`
and `agy::read` read every row; the store only spares them the tar. So their
first and last pages cost the same, and that cost follows the database's size.
The end of a transcript (`archives::transcript`) is 8 MB of lines to parse, so
it stays near 200 ms wherever the session is.

## Options

The framework's disks give a whole file as a stream (`storage::read_stream`)
and no ranged read: `read_range` is the crate's own (`pub(crate)`), used by
`storage::response` for HTTP ranges. So "seek" means "read a small file".

Each option was measured with the same test, by changing the part size and
the compression of the store (the numbers are one round, at the same load):

| Option | Store | First page | Last page |
| --- | --- | --- | --- |
| (a) plain files for N days, then the tar only | 152 MB, for N days | 14.3 ms | 14.4 ms, then 110 ms after N days |
| (b) a permanent uncompressed store (1 MiB parts, raw) | 152 MB (7.0× the archive) | 14.3 ms | 14.4 ms |
| (c) one compressed file per session | 23.0 MB | 118.5 ms | 119.2 ms |
| (c) parts of 4 MiB, zstd level 3 | 23.8 MB | 14.6 ms | 13.9 ms |
| (c) parts of 1 MiB, zstd level 3 | 26.9 MB | 12.7 ms | 13.0 ms |
| **(c) parts of 1 MiB, zstd level 9 (chosen)** | **22.9 MB (1.05× the archive)** | **12.9 ms** | **13.2 ms** |

(a) meets the goal only while the files are kept; the issue's yardstick is an
archive kept for good, so after N days it is the old cost again. (b) meets it
and takes seven times the archive for good. One compressed file per session
reads the whole session for every page, so it does not meet it either; making it
seekable needs a frame index and a ranged read the framework does not give.
Compressed parts are seekable compression with the frame index as file names:
part `n` of a file holds bytes `n × 1 MiB` up to the next part, so a page names
the parts it needs. Parts of 1 MiB at level 9 take 15% less than at level 3 and
read as fast; level 9 costs the index about 1.5 s more for this archive, once
per tar. Parts of 4 MiB save a little more but decompress 2 to 3 times as much
per page.

## Decisions

1. **A session store beside the tar** (`actions::session_store`). Every file a
   session page reads (a `native::NATIVE` session file, T3's database and its
   kept copies) is cut into 1 MiB parts, each compressed alone at zstd level 9,
   at `session-store/<tar sha256>/<n>/<part>.zst`, with `manifest.json`
   (path, part directory, size). The tar stays as it is and the download gives
   it byte for byte.

2. **Named by the tar's sha256.** The store is the tar's content, whichever row
   points at it, so a capture's new snapshot or the delete's tar is a new
   store and nothing renames one. A delete that is tried again with the same
   file name and another tar gets another store.

3. **The index writes it.** `index::archive_sessions` writes the store before it
   reads the sessions, unless the manifest is there. The index is due whenever a
   tar is new (its `indexed_sha256` differs), so every capture snapshot and
   every delete gets a store, and `CURRENT_INDEX_VERSION` 3 backfills the
   archives kept before. The manifest is written last, so a store a crash left
   half written is never read, and the next write goes over it. A write that
   fails fails that read of the index, which is tried again later.

4. **The readers keep their signatures and fall back to the tar.**
   `archives::member_range`, `extract_member` and the end that
   `archives::transcript` reads ask the store first and read the tar when there is
   no manifest or it does not hold the file. So nothing breaks during the
   backfill or after a store is lost.

5. **A store goes when no row has its tar.** `session_store::sweep` removes
   every store whose sha256 is no archive's `tar_sha256`. `index::run` calls it
   first (a capture's older snapshot), and `archives::expire` calls it last (an
   archive that expired). A store written for a tar that a row stopped pointing
   at during the write is removed by the next sweep.

## Consequences

- An archive takes about twice its space: the measured store is 1.05 times the
  compressed tar. Parts compress less than one stream because a part cannot
  refer to what another part holds. `archives::stored_bytes` and the Statistics
  page's `storage_bytes` still count the tars alone.
- The index reads each new tar twice, once to write the store and once to
  parse the sessions. That is about 1.5 to 2 s for a 152 MB tar, in the
  background, on the queue `sessions`.
- A capture that changes every quarter of an hour writes its whole store
  again each time, and the previous one is removed by the next index run.
- A disk other than the local one (S3, Laravel Cloud) works unchanged: the store
  is ordinary files read with `storage::get_with_limit`. Each part is then one
  request, so a page there costs one or two requests instead of the whole tar.
