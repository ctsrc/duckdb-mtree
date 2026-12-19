# Remaining work

Tested on macOS Catalina 10.15.8 (APFS) with Apple's `mtree`.
Anything not listed under "Verified" has not been run on a Mac.

## State

The goal is a lossless mtree → DuckDB → mtree roundtrip, plus correct reports of
a Catalina machine. The functionality is complete. What is left is one run of
`scripts/verify-head.sh` on the Mac and release housekeeping.

**Verified on the Mac**
- Correct report of the system volume (489,469 entries, `check` OK). `-x` alone
  does not work on 10.15.8, because `/` and `/System/Volumes/Data` share a
  device number. The sample exclude file now holds the data volume and the 18
  firmlinks. Reproduced on 2026-12-19 with `scripts/probe-system-volume.sh`:
  same 489,469 entries and the same split by top-level name (`System` 470,145,
  `usr` 19,215, `sbin` 62, `bin` 37), checks S1 and R1-R7 all ok, 37 minutes in
  all with a single password prompt.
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

**Verified on Linux (2026-12-19)**
- `cargo test --release` passes in full, 68 tests, including the two real-data
  roundtrips `roundtrip_data_main_segment` and `roundtrip_data_segment_root` that
  had never run. It was linked against the prebuilt libduckdb 1.5.6 instead of
  the bundled build, so the Mac and CI runs still count. `cargo clippy
  --all-targets --all-features -- -Dwarnings` and `cargo fmt --check` are clean.
- `scripts/verify-head.sh` was run here against small real reports and with a
  corrupted report, and it flags the difference.

**Tested on Linux only, with a fake `mtree`**
`mtree-exclude-disallowed-files`, `mtree-bisect`, and the logic of
`mtree-segments` (its real run on the Mac is listed above).

## Left to do

### 1. Verify HEAD on the Mac (required, about 1 hour)
Run `scripts/verify-head.sh` from the repository root and send the output. It:
1. builds and runs `cargo test --release` on the Mac. The segment tests use a
   shell script that stands in for `mtree`, and that is where the Mac differed
   from Linux before;
2. runs `segments_work/import.sh`, then exports every segment database with the
   real `duckdb-mtree export` and compares it byte for byte with its report.
   This is the first test of `import.sh` and of `export` on real data;
3. imports a big report (by default `probe-system-volume/system.txt`, 238 MB; set
   `BIG=` for another), runs `check` on it, exports it again and compares, with
   time and peak memory of each step. Both `import` and `check` read the whole
   report into memory. If that is a problem, say so in the README rather than
   rewriting the reader.

When every line says `ok`, move the results to "Verified on the Mac" and delete
this section.

### 2. Release housekeeping
- Add a `LICENSE` file. `Cargo.toml` says ISC, but the repository has no license
  text.
- Bump the version. `Cargo.toml` now has `readme`, `keywords`, `categories` and
  an `exclude` for `.github` and this file; `cargo package` gives 61 files,
  86 KiB compressed.
- Confirm CI (build, test, clippy `-Dwarnings`, fmt) is green on GitHub.
- `.cargo/config.toml` sets `CXXFLAGS=-std=c++17`. Cargo reads it only when it
  builds inside the repository, not for `cargo install duckdb-mtree`. If that
  install fails on the Mac without it, document
  `CXXFLAGS=-std=c++17 cargo install duckdb-mtree`.

## Decided
- **Non-UTF-8 names:** `import` fails with an error. APFS names are UTF-8, so it
  should not occur on macOS; FreeBSD or ZFS reports could trigger it. Documented
  in the README. Storing paths as `BLOB` is not planned.
- **Scope:** Apple's `mtree` on Catalina. Other macOS versions and other mtree
  implementations are untested, and the README says so.
- **Unsupported keywords** (`sha256digest`, `device`, …) are refused at import,
  so nothing is dropped silently.
- **Path stack:** a report that stops early, with directories still open at the
  end, imports without error, because that is what a report cut short by an
  unreadable file looks like. A comment before `..` that names a shallower
  directory than the one being closed cannot be told from the comment mtree
  writes after a loop, so it is trusted. Both, and the cases without comments, are
  pinned by tests in `src/tests/paths.rs`. Reports from other mtree
  implementations were not available to test.
- **`mtree-bisect`:** its purpose (the name that cannot be found after a firmlink)
  is solved by `mtree-segments`. Peeling is documented in the README. No more
  features.

## Won't do
- Find out what mtree does with `..` after a firmlink (`fs_usage`, `dtruss`) and
  file an Apple bug. Interesting, but not needed: the workaround is verified.
- Staleness detection for `mtree-segments` work directories (delete the work
  directory or the segment's marker files; documented).
- Parallel segment runs.
- Migrating databases made before the `link` column existed: re-import.
