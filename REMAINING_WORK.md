# Remaining work

Tested on macOS Catalina 10.15.8 (APFS) with Apple's `mtree`.
Anything not listed under "Verified" has not been run on a Mac.

## State

The goal is a lossless mtree → DuckDB → mtree roundtrip, plus correct reports of
a Catalina machine. The functionality is complete. What is left is peak-memory
figures from the Mac and release housekeeping.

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
  the `duckdb-mtree export` command. The command itself has since been checked
  on the system-volume report (below); the segment databases have not been
  exported with it.
- `scripts/probe-escapes.sh`: `?` is written as `\077`; names with `? * [ ] \`,
  spaces, `'` and non-ASCII survive import → export; Apple's mtree honours
  backslash escapes in exclude files.
- `scripts/verify-head.sh` at `0d0a143` (2026-12-19): `cargo test --release`
  passes, 68 tests, including the two real-data roundtrips. The system-volume
  report (227 MiB, 489,469 entries, 598,310 rows with the `..` rows) goes
  through the real commands: `import` 18 s, `check` 9 s (OK), `export` 14 s, and
  the exported text is byte-identical to the report. No peak-memory figures:
  that run's script found no way to measure them on macOS 10.15.8 (fixed since).

**Verified on Linux (2026-12-19)**
- `cargo test --release` passes in full, 69 tests, including the two real-data
  roundtrips `roundtrip_data_main_segment` and `roundtrip_data_segment_root`. It
  was linked against the prebuilt libduckdb 1.5.6 instead of the bundled build.
  `cargo clippy --all-targets --all-features -- -Dwarnings` and `cargo fmt
  --check` are clean.
- A test runs the `import.sh` that `mtree-segments` writes, with a stand-in
  importer in a directory with an apostrophe in its name: quoting, `mkdir`,
  `rm -f` on a second run, and the failure status are exercised.
- `scripts/verify-head.sh` was run here against small real reports and with a
  corrupted report, and it flags the difference.

**Tested on Linux only, with a fake `mtree`**
`mtree-exclude-disallowed-files`, `mtree-bisect`, and the logic of
`mtree-segments` (its real run on the Mac is listed above).

## Left to do

### 1. Peak memory on the Mac (required, a few minutes)
`import` and `check` read the whole report into memory, and the Mac run gave no
figures. Run `SKIP_TESTS=1 scripts/verify-head.sh` and send the output; the big
report gives import, `check` and export with time and peak memory. If the peak is
a problem, say so in the README rather than rewriting the reader.

### 2. `import.sh` and the segment databases (optional, about 1 hour)
Step 2 of `verify-head.sh` was skipped: there was no `segments_work/` in the
repository root. It needs the work directory of a finished `mtree-segments` run
(`WORK=<dir>`), or a new run, which takes about an hour and needs sudo. It would
be the first run of the real importer through `import.sh`, and of `export` on
the segment databases. The value is small now: a test runs `import.sh`, and the
real `export` is verified on a real report.

### 3. Release housekeeping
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
  is solved by `mtree-segments`. Peeling is documented in the rustdoc of
  `mtree-bisect`. No more features.

## Won't do
- Find out what mtree does with `..` after a firmlink (`fs_usage`, `dtruss`) and
  file an Apple bug. Interesting, but not needed: the workaround is verified.
- Staleness detection for `mtree-segments` work directories (delete the work
  directory or the segment's marker files; documented).
- Parallel segment runs.
- Migrating databases made before the `link` column existed: re-import.
