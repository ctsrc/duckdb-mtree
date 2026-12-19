# Remaining work

Version 0.4.0. Tested on macOS Catalina 10.15.8 (APFS) with Apple's `mtree`.
Anything not listed under "Verified" has not been run on a Mac.

## State

The goal is a lossless mtree → DuckDB → mtree roundtrip, plus correct reports of
a Catalina machine. The functionality is complete. What is left is verifying the
final code on the Mac, a few small decisions, and release housekeeping.

**Verified on the Mac**
- Correct report of the system volume (489,469 entries, `check` OK). `-x` alone
  does not work on 10.15.8, because `/` and `/System/Volumes/Data` share a
  device number. The sample exclude file now holds the data volume and the 18
  firmlinks.
- Correct report of the data volume via `mtree-segments`: 18 of 18 segments start
  in the right directory, the main report is `check` OK, no path occurs twice.
- Keyword order (`xattrsdigest`, `acldigest`) fixed. All 18 segment reports and
  databases render byte-identically to the original reports (228,665 entries).
  That comparison used a Python DuckDB dump plus the library's renderer, **not**
  the `duckdb-mtree export` command.
- `scripts/probe-escapes.sh`: `?` is written as `\077`; names with `? * [ ] \`,
  spaces, `'` and non-ASCII survive import → export; Apple's mtree honours
  backslash escapes in exclude files.
- The small roundtrip tests (`a`, `b`, `b_surfer`, `loop_and_links`) passed on
  2026-12-16, before several later changes.

**Tested on Linux only, with a fake `mtree`**
`mtree-exclude-disallowed-files`, `mtree-bisect`, and the logic of
`mtree-segments` (its real run on the Mac is listed above).

## Left to do

### 1. Verify HEAD on the Mac (required, about 1 hour)
1. `cargo test --release`. Must pass in full, including the two real-data
   roundtrips `roundtrip_data_main_segment` and `roundtrip_data_segment_root`,
   which have never run.
2. Export the real databases with the actual command and compare: run
   `sh segments_work/import.sh`, then for each segment
   `duckdb-mtree export seg.duckdb | cmp - seg/report.mtree`. This is the first
   test of `import.sh` and of `export` on real data.
3. Import the largest report you have (the 211 MB data-volume report, or the
   626 MB report of `/`). Record time and peak memory of `import` and of `check`;
   both read the whole report into memory. If memory is a problem, say so in the
   README rather than rewriting the reader.

### 2. Decisions (each is a README note unless you want code)
- **Non-UTF-8 names:** `import` fails with an error when a name decodes to
  invalid UTF-8 (`unvis` in `src/lib.rs`). APFS names are UTF-8, so this should
  not occur on macOS; reports from FreeBSD or ZFS could trigger it. Either
  document the limit or store paths as `BLOB`. Recommended: document.
- **Other mtree implementations and macOS versions:** untested. The new README
  states the supported scope as Apple mtree on Catalina. Keep that, or test a
  newer macOS and FreeBSD.
- **Unsupported keywords** (`sha256digest`, `device`, …) are refused at import
  by design. Keep; documented.

### 3. Optional hardening
- Path stack (`DirStack`): add tests for reports without `# path` comments,
  hand-edited comments, names with trailing spaces, and a directory still open
  at end of file (currently silent). Reports from other mtree implementations
  are the main reason to do this.
- `mtree-bisect`: document "peeling" (to find a second culprit, append the first
  to `bisect_work/base-exclude.txt` and rerun with the same `-w`; "baseline does
  not fail" is then the good outcome). The problem it was built for (K2, a name
  that cannot be found after a firmlink) is solved by `mtree-segments`, so
  adding features is not worth it.

### 4. Release housekeeping
- Add a `LICENSE` file. `Cargo.toml` says ISC, but the repository has no license
  text.
- `Cargo.toml`: add `readme`, `keywords`, `categories`. Run
  `cargo publish --dry-run` and check the package size.
- Confirm CI (build, test, clippy `-Dwarnings`, fmt) is green on GitHub. It runs
  the DuckDB tests on Linux, so the old worry that they cannot be built in a
  sandbox no longer matters.
- Publish 0.4.0 if it is not already on crates.io (not checked).
- Shrink the repository, see below.

## Repository size

The bare repository is 131 MB, but everything reachable from a branch or tag is
181 KiB packed (a `file://` clone is 368 KB). The excess is three **unreachable,
never committed** loose objects:

| Object | Raw size | Content |
|---|---|---|
| `25f8114…` | 238 MB | an mtree report with `tree: /` (4.0 M lines, user and host name in the header) |
| `5bef13d…` | 82 MB | a DuckDB database file (v1.5.6) |
| `1db7428…` | 45 MB | a Parquet file, probably the default `mtree_staged.parquet` |

They are not referenced by any commit, tag or reflog, and the repository was
never packed, so nothing has ever pruned them. Most likely they came from
`git add -f` or `git stash -a` run over the gitignored output files
(`mtree_out/`, `mtree_duckdb/`, `/mtree_staged.parquet`); the history alone does
not show which. They are not sent by `git push` or a `file://` clone, but a
local-path clone and a tarball of the repository both carry them. To remove them
(this also drops two old pre-rebase commits that nothing points to):

```sh
git -C duckdb-mtree.git gc --prune=now
```

The report blob is a full file listing of a macOS volume, so do not share the
repository in its current state. Avoid `git add -f` and `git stash -a` here.

## Won't do
- Find out what mtree does with `..` after a firmlink (`fs_usage`, `dtruss`) and
  file an Apple bug. Interesting, but not needed: the workaround is verified.
- Staleness detection for `mtree-segments` work directories (delete the work
  directory or the segment's marker files; documented).
- Parallel segment runs.
- Migrating databases made before the `link` column existed: re-import.
