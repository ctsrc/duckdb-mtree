# Remaining work

Tested on macOS Catalina 10.15.8 (APFS) with Apple's `mtree`.
Anything not listed under "Verified" has not been run on a Mac.

## State

The goal is a lossless mtree → DuckDB → mtree roundtrip, plus correct reports of
a Catalina machine. The functionality is complete and has been verified on the
Mac. What is left is the saved output of some steps of the test procedure, and
one open question about `cargo install`.

**Verified on the Mac**
- Correct report of the system volume (489,469 entries, `check` OK). `-x` alone
  does not work on 10.15.8, because `/` and `/System/Volumes/Data` share a
  device number. The sample exclude file now holds the data volume and the 18
  firmlinks. Reproduced on 2026-12-19 with `scripts/probe-system-volume.sh`:
  same 489,469 entries and the same split by top-level name (`System` 470,145,
  `usr` 19,215, `sbin` 62, `bin` 37), checks S1 and R1-R7 all ok, 37 minutes in
  all with a single password prompt. Again on 2026-12-20: same 489,469 entries
  and the same split, S1 and R1-R7 all ok, scan 12:13, mtree 1,406 s.
- Correct report of the data volume via `mtree-segments`: 18 of 18 segments start
  in the right directory, the main report is `check` OK, no path occurs twice.
  Again on 2026-12-20 (the scan was reused from a `--plan-only` run): the
  firmlinks found match `/usr/share/firmlinks`, 18 of 18 segments verified,
  `main report: OK` (14 entries), mtree took 53:46 in all (`Users` 41:34,
  `Library` 8:50).
- Keyword order (`xattrsdigest`, `acldigest`) fixed. All 18 segment reports and
  databases render byte-identically to the original reports (228,665 entries).
  That comparison used a Python DuckDB dump plus the library's renderer, **not**
  the `duckdb-mtree export` command. The command itself has since exported all
  18 segment databases byte-identically (below).
- `scripts/probe-escapes.sh`: `?` is written as `\077`; names with `? * [ ] \`,
  spaces, `'` and non-ASCII survive import → export; Apple's mtree honours
  backslash escapes in exclude files.
- `scripts/verify-head.sh` at `52a8ee3` plus uncommitted changes (2026-12-20),
  all lines ok:
  - `cargo test --release` passes, 69 tests, including the two real-data
    roundtrips;
  - `sh segments_work/import.sh` imports all 18 segment reports (13 s, peak
    389 MiB), and the real `duckdb-mtree export` of each of the 18 databases is
    byte-identical to its report. The largest reports are `Users` (65 MiB, peak
    187 MiB) and `Library` (47 MiB, peak 187 MiB);
  - the system-volume report (227 MiB, 489,469 entries, 598,310 rows with the
    `..` rows): `import` 19 s with a peak of 1301 MiB (5.7 times the report),
    `check` 9 s with 634 MiB (2.8 times), `export` 13 s with 880 MiB (3.9
    times), and the exported text is byte-identical to the report. The earlier
    run of 2026-12-19 gave the same results without memory figures.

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

### 1. Outputs of the test procedure that were not saved
The 2026-12-20 run saved the output of steps 5, 6 and 9 of "Testing on freshly
installed macOS Catalina" in the README. For the others there is none, because the
Terminal window was closed. The procedure now saves every step in
`fresh-mac-results/`. Rerun steps 0.7, 2, 3, 4, 7, 8 and 10 and send that directory
(step 0.7 records the hardware and the versions used). Then record the results
above and delete this item.

### 2. A run on a freshly installed machine (optional)
Everything above ran on the development Mac, where the tools have been used
before. Step 0 of the procedure (Command Line Tools, rustup, the `duckdb` client
in `~/bin`, Full Disk Access) and the claim that the rest works from a clean
checkout have not been tried on a clean machine. Step 10, the negative control
for `check`, has also only been seen on this Mac. A run on a freshly installed
Catalina, following the README from the top, would cover these.

### 3. `cargo install duckdb-mtree` without `CXXFLAGS`
`.cargo/config.toml` sets `CXXFLAGS=-std=c++17`. Cargo reads it only when it builds
inside the repository, not for `cargo install duckdb-mtree`. Step 11 of the
procedure tests this. If the install fails on the Mac without it, document
`CXXFLAGS=-std=c++17 cargo install duckdb-mtree`; if it works, drop this item.

## Decided
- **Memory:** `import`, `export` and `check` read the whole report into memory;
  the measured peaks (above) are documented in the README. The reader is not
  rewritten, because `mtree-segments` keeps reports small (the largest segment
  report of the data volume was 65 MiB). Only one report was measured.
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
