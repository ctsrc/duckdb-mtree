# Remaining work

Tested on macOS Catalina 10.15.8 (APFS) with Apple's `mtree`.
Anything not listed under "Verified" has not been run on a Mac.

## State

The goal is a lossless mtree → DuckDB → mtree roundtrip, plus correct reports of
a Catalina machine. The functionality is complete and has been verified on the
Mac. What is left is one open question about `cargo install`, a small decision
about staging files, and an optional run on a freshly installed machine.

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

- The steps of "Testing on freshly installed macOS Catalina" that were rerun with
  saved output (received 2026-12-21), all on the development Mac, a MacBook Pro
  (MacBookPro9,2, i5-3210M, 16 GiB, macOS 10.15.8 build 19H2036, set up on
  2026-12-02; rustc 1.100.1, DuckDB client v1.5.6):
  - step 2: `import` of `a.txt` prints `loaded 17 entries, 21 non-entry lines`
    and the export is identical;
  - step 3: `scripts/probe-escapes.sh`, all passed;
  - step 4: `..` from `/System/Volumes/Data/Applications` leads to `/`. The
    firmlinks list has 18 entries, and 17 are found because `/AppleInternal` does
    not exist here;
  - step 7a: `mtree-exclude-disallowed-files` over the data volume: 214,228 files
    read, 28,430 dirs, 0 newly excluded, 17 firmlinks, "matches
    /usr/share/firmlinks", exit status 0;
  - step 7b: `mtree-bisect` on a healthy tree stops with "the baseline run … does
    not fail, so there is nothing to bisect", exit status 1;
  - step 8: `import.sh` exits 0, and `duckdb -init segments_work/combine.sql -c
    "SELECT …"` lists all 18 segments from the view `mtree_all` (253,361 entries
    in all);
  - step 10, the negative control: `/System/Volumes/Data/sw` exists on this Mac,
    so `./sw` was excluded and the plain mtree run finished (exit status 0).
    `check` says `WRONG`, exit status 3: 743,301 entries, 17 firmlinks, 614
    entries where the volume holds only firmlinks, 489,353 entries (65.8 %) that
    come from the system volume. The 614 and the 489,353 are the same as in the
    first such report seen on this Mac;
  - the `time -l` output on macOS 10.15.8 has the form that `verify-head.sh`
    reads (`maximum resident set size` in bytes).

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

### 1. `cargo install duckdb-mtree` without `CXXFLAGS`
`.cargo/config.toml` sets `CXXFLAGS=-std=c++17`. Cargo reads it only when it builds
inside the repository, not for `cargo install duckdb-mtree`. Step 11 of the
procedure tests this, and its output (`11-cargo-install.txt`) was not among the
files received. If the install fails on the Mac without it, document
`CXXFLAGS=-std=c++17 cargo install duckdb-mtree`; if it works, drop this item.

### 2. Staging files are left behind
`import` writes a Parquet staging file and never removes it: `mtree_staged.parquet`
in the current directory, or `<segment>_staged.parquet` next to each database that
`import.sh` makes. This is now documented. Decide whether `import` should remove
the file it made after a successful load (suggested), possibly with an option to
keep it. A test of `load` and the `import.sh` test would need a small change.

### 3. A run on a freshly installed machine (optional)
Everything above ran on the development Mac, where the tools have been used
before. Step 0 of the procedure (Command Line Tools, rustup, the `duckdb` client
in `~/bin`, Full Disk Access) and the claim that the rest works from a clean
checkout have not been tried on a clean machine, and neither has step 10 there. A
run on a freshly installed Catalina, following the README from the top, would
cover these.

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
