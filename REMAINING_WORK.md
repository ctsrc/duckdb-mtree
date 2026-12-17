# duckdb-mtree: remaining work and known issues

Environment of all observations: macOS Catalina 10.15.8, APFS, `mtree` shipped with macOS, Rust 1.100.1 / edition 2024.
Labels used below: **[observed]** seen on the machine, **[inferred]** follows from observations but the mechanism was not seen, **[unverified]** assumed, never run.

## 0. State of play

| Area | Status |
|---|---|
| `duckdb-mtree` import / export / roundtrip | **Done [observed, Mac].** All DuckDB roundtrip tests pass (56 tests), including two whole real reports. The `export` of all 18 segment databases of a data volume (228,665 entries, incl. `Library` and `Users`) is byte-identical to the reports. Import was never at fault; the one bug found was the keyword order of `xattrsdigest` / `acldigest` (W4, fixed). |
| `duckdb-mtree check` | Done. Flags firmlink damage in a data-volume report. Verdict on the real report: `WRONG`, exit 3. |
| `mtree-exclude-disallowed-files`, `mtree-bisect` | Done and tested against a fake `mtree` on Linux. Firmlink detection has only been tested with symlink stand-ins. |
| `mtree-segments` | Written (W2). Tested on Linux only: directories stand in for firmlinks, a shell script for mtree (50 tests without DuckDB pass here: `cargo test --lib -- --skip roundtrip_` against a type-only stub of the `duckdb` crate; the whole suite, 56 tests, is run on the Mac). The SQL it writes was run in Python DuckDB 2.0.1 (the crate bundles 1.x). **Run on the real data volume (macOS Catalina) on 2026-12-15: all 18 segments verified, see W2.** |
| A **correct** report of the data volume | **Done [observed].** Produced with `mtree-segments` and verified (W2): 18 of 18 segments start where they should, the main report is `OK`, no path occurs twice, the combined view agrees with the loader's counts, and every segment database exports back to its report. |

## 1. Known issues, with repro

### K1. A plain `mtree -p /System/Volumes/Data` report is wrong, silently **[observed]**
- **Cause (inferred):** `/usr/share/firmlinks` lists directories (`/Applications`, `/Library`, `/Users`, `/Volumes`, `/cores`, `/opt`, `/private`, `/usr/local`, …) that the system shows in two places. `..` out of `/System/Volumes/Data/Applications` leads to `/`, not to the Data root. mtree walks with relative names, so names visited after leaving a firmlink are looked up in the wrong directory. Names that exist in both volumes silently resolve to the system volume (`System`, `usr`).
- **Repro:**
  ```zsh
  python3 -c 'import os; os.chdir("/System/Volumes/Data/Applications"); os.chdir(".."); print(os.getcwd())'   # prints /
  cp <your exclude file> /tmp/excl_nosw.txt; echo ./sw >> /tmp/excl_nosw.txt        # see K2 for why ./sw
  sudo mtree -c -x -X /tmp/excl_nosw.txt -K gname,btime,atime,ctime,ptime,inode,type \
       -p /System/Volumes/Data/ > /tmp/data_nosw.txt                                # ~4 min
  duckdb-mtree check /tmp/data_nosw.txt          # WRONG, exit 3
  ls -A /System/Volumes/Data/usr                 # libexec local share
  grep -n 'usr/standalone' /tmp/data_nosw.txt | head -1   # present in the report anyway
  grep -n 'inode=1152921500311879682' /tmp/data_nosw.txt  # root `.` and `./System/Volumes/Data` share an inode
  ```
- **Measured on the real report:** 17 firmlinks present; 614 entries where the Data volume holds only firmlinks; 489,353 of 710,800 entries (68.8%) are those or below them. By top level: `System` 473,941 (66.7%), `Users` 107,421, `Library` 103,495, `usr` 19,458, `private` 4,523, `Applications` 1,953. The Data volume's own `System` contains only `Library`.
- **Not known:** whether `Library`, `Users`, `private` content is right. `check` can only prove damage where the Data volume is known to hold nothing but firmlinks (`System`, `usr`, `System/Library`, …). Theory: those names are firmlinks in `/` too, so they resolve into the Data volume anyway.
- **Motivation for W2.**

### K2. `mtree: sw: No such file or directory` **[observed]**
- A top-level directory that exists only on the Data volume (here Fink's `sw`) cannot be found after a firmlink was left.
- **Minimal repro** (from `mtree-bisect`, 9 rounds, 7 min after a 22-min scan): `bisect_work/minimal.exclude` excludes everything except `./Applications` (even with all its children excluded) and `./sw`.
  ```zsh
  sudo mtree -c -x -X bisect_work/minimal.exclude -p /System/Volumes/Data/ > /dev/null    # fails in <1 s
  ```
  `sw` alone passes. The failure needs `Applications` to sort before `sw` (mtree sorts names, uppercase first).
- Without such an entry there is no error, only K1.

### K3. `-x` did not keep mtree out of the system volume **[observed, mechanism unknown]**
`System` (a different device from the Data root) was walked in full (473,941 entries) in a report made with `-x`. The `Data` entry under `System/Volumes` was printed without descent and **without a closing `..`**, which fits a loop detection (same inode as the root) **[inferred]**. Why the device check did not apply earlier is unexplained. Repro: K1.

### K4. Databases made before the `link` column existed cannot be exported **[inferred from the code, not run]**
`EXPORT_SQL` now selects `e.link`. Repro: create a DB with the previous version, run `duckdb-mtree export old.duckdb` with the new one → error about the missing column. Their stored `path` values are also one level too deep for reports containing a loop. Workaround: re-import. Decision pending (W3).

### K5. The old importer rejected symlinks **[observed, fixed in the update, fix unverified on the Mac]**
`Error: line 1047 / keyword "link" has no column in mtree_entries` on `/tmp/data_nosw.txt` (17,717 symlinks). After the update:
```zsh
duckdb-mtree /tmp/data_nosw.txt /tmp/data.duckdb /tmp/data_staged.parquet
duckdb-mtree export /tmp/data.duckdb | cmp - /tmp/data_nosw.txt && echo IDENTICAL
```

### K6. The scans are slow and touch every file **[observed]**
`mtree-exclude-disallowed-files` and `mtree-bisect` read one byte of every regular file: 184,604 files, 23,695 dirs ≈ 22–24 min. Reading a byte of an iCloud-evicted file may download it **[unverified]**. Directories without search permission cannot be tested for firmlinks (counted as "could not be checked").

### K7. `mtree-bisect` quirks **[observed / by design]**
- To look for a *second* trigger, append the first culprit to `bisect_work/base-exclude.txt` and rerun with the same `-w` (the scan is skipped). If nothing else triggers it the run stops with "the baseline run … does not fail, so there is nothing to bisect", which reads like an error but is the good outcome. **Not documented in the README.**
- `-k` accepts only top-level entries; changing `-X` after the first run has no effect (the work copy is not refreshed); only one round runs at a time.

### K8. `check` limits **[by design]**
Applies only to reports whose header says `tree: /System/Volumes/Data` (else exit 4; `--assume-data` overrides). `OK` is not proof. A hand-placed file under `usr` or `System` is reported as an intruder. The firmlink list is the Catalina one; other macOS versions may differ. The whole report is read into memory (peak memory on the 211 MB report **not measured**).

## 2. Remaining work

### W1. Verify what shipped, on the Mac (P0, ~1 h)
1. **Done [observed, Mac, 2026-12-16]:** `cargo test --release` compiled and ran the DuckDB code: `roundtrip_a`, `roundtrip_b`, `roundtrip_b_surfer` and `roundtrip_loop_and_links` passed (so `link` in `COLUMNS`, the load `params!`, `EXPORT_SQL` and `row.get(24)` are right). That run had 4 failures, all in the segment tests, all caused by the fake mtree using GNU `stat -c`; fixed (it uses `ls -di` now). Still to run: the two new real-data roundtrips, `roundtrip_data_main_segment` and `roundtrip_data_segment_root`.
2. K5 command above on the full 211 MB report: end-to-end test of the DuckDB path at scale, also timing and memory.
3. Firmlink detection on real firmlinks (the `..` test was only exercised with symlinks):
   ```zsh
   sudo target/release/mtree-exclude-disallowed-files -p /System/Volumes/Data/ -X <copy of exclude file>
   ```
   Expect `firmlinks: N directories …` then `matches /usr/share/firmlinks`. Any "found, but not in" / "in …, but not found" line means the detection or the list is wrong; send the output.
4. `mtree-segments --plan-only` and the full run: W2.
5. `mtree-bisect` top-level warning (`note: N top-level entries are firmlinks …`): never exercised on Linux.

### W2. Produce a correct data-volume report (P1, the point of the whole effort)
**Status: implemented as `mtree-segments` (`src/segments.rs`, `src/bin/mtree-segments.rs`) and run on the real data volume; nearly done.** Usage is in the README.
- **Motivation:** K1 and K2. Without it every Data-volume database is untrustworthy, whatever the loader does.
- **What was built:** a scan (`Scanner` with the new `prune_firmlinks`) finds the firmlinks by the `..` test and walks each as a segment of its own, nested ones included. Every segment has its own exclude file (the user's patterns rewritten for the segment, plus what the scan found unreadable). mtree is then run over `main` with the firmlinks excluded and over each firmlink with `-p <root>/<firmlink>`. All state is in a work directory and every step resumes. `--plan-only` stops after the scan.
- **Decisions taken** (the open questions of the previous version):
  - *Runs mtree itself*, and also has `--plan-only`.
  - *Storage: one database per segment plus a generated `combine.sql`* (the recommended option; no schema change, no `COLUMNS`/`Row`/export change). `combine.sql` attaches the databases read-only and defines the temp view `mtree_all` (column `segment`, full `path`). `source_line` is unique only with `segment`. `import.sh` imports each report. Change this if you prefer a `segment` column in `mtree_entries`.
  - *Firmlink's own entry* comes from its segment's `.` row (as found earlier); the main report does not contain it.
  - *Resumable*: per segment `scan.done` and `report.mtree`; a failed run leaves only `report.mtree.partial` and `stderr.txt`.
  - *Exclude patterns*: components of a pattern with `/` are matched against the segment's path one by one; patterns without `/` carry over (`derive_patterns`, tested).
- **Result of the run on the Mac [observed], 2026-12-15:**
  - `--plan-only`: 17 firmlinks, 18 segments, `the firmlinks found match /usr/share/firmlinks` (nested ones included). Nothing was unreadable, nothing newly excluded. Scan: 19:44 (`Users` 15 min). The main segment holds 2 files and 11 directories.
  - Full run: mtree 39:20 in all (`Users` 29:42, `Library` 6:29, `private` 2:16, the rest under 20 s). No segment failed.
  - Verification: every segment's `.` inode equals what `stat` shows for the firmlink (18 of 18), and the main report is `OK` under `check` (14 entries). So **mtree does start in, and stay in, the firmlink it is given**, and excluding the firmlinks from the main run **avoids K2** (the main run finished at once, without error). K3 did not recur: nothing outside the firmlinks was walked.
  - Import: all 18 reports loaded (250,585 rows in all). In the combined view, `System/` has only `Library` and `usr/` only `libexec`, `local`, `share`, as `ls -A` shows (acceptance criterion 3).
- **Seen in the headers:** mtree prints the start directory as the system volume shows it, not as it was given: `tree: /System/Library/PreinstalledAssets` for `-p /System/Volumes/Data/System/Library/PreinstalledAssets`. `check` therefore does not apply to a segment's report, only to `main`, whose header says `/System/Volumes/Data`.
- **Found on the way:** the databases hold a row without a path for every `..` line that closes a directory (needed to export the report again); `duckdb-mtree` counts them as entries. They are 24,162 of the 250,585 rows, one per directory plus one per segment root. The first version of `combine.sql` did not leave them out, so `mtree_all` had NULL paths; fixed (`WHERE path IS NOT NULL`), the view now has 226,423 entries. My earlier "scale" comparison with the 710,800 entries of the wrong report has to use that figure, and the wrong report's count probably includes its own `..` rows too.
- **Closed [observed, 2026-12-16]:**
  1. Counts by type in the combined view: 192,696 files, 24,709 dirs, 11,211 links, 47 sockets, 2 fifos = 228,665 entries, which is the sum of the loader's counts minus the `..` rows. They differ a little from the figures the scans gave (192,629 files, 24,718 dirs incl. roots): files and directories come and go on a live volume between a segment's scan and its mtree run **[inferred]**.
  2. Export roundtrip of every segment database: 18 of 18 `ok` (after the keyword-order fix, W4).
  3. The old, wrong database of the data volume is deleted and replaced by the segment databases (W3).
- **Assumptions that remain unverified:** none of those behind the approach; see "Result" above. Still **[inferred]**: that a main report with the firmlinks left out passes `check` on every volume (it did here).
- **Known limits:**
  - The scan reads a byte of every file, as in K6, so a full run costs the 22–24 min of the scan plus the mtree runs. It runs once; a finished scan is not repeated.
  - A directory that cannot be tested for `..` counts as an ordinary directory (the scan's summary says how many). If that hides a firmlink, mtree meets it inside a segment.
  - Segments run one after another.
  - Names that are not valid UTF-8 in a *firmlink* path fail `combine_sql`; they cannot occur on the real list.
  - `import.sh` and the importer were not run (W1.1 applies).
  - If the exclude file or the volume changes, delete the work directory or the `scan.done` / `report.mtree` of the segment: finished steps are never checked for staleness.

### W3. Old databases (closed)
**Decision (2026-12-16): no migration.** The old database of the data volume, made from the wrong report (K1), is deleted and replaced by the segment databases. A database made before the `link` column existed (K4) is re-imported from its report, not converted; so is any database of a report with a loop (paths cannot be repaired in place).

### W4. Keyword order and `?` escape (P1)
**Status: the keyword order is settled and fixed; the `?` escape is still unconfirmed.**
- **What went wrong [observed]:** the first export roundtrip of the segment databases on the Mac failed for 14 of 18 reports (`cmp` said `differ` in the first entry). Cause: `keywords()` wrote `xattrsdigest` and `acldigest` right after `nlink`, taken from the `/set` line, so lines wrapped in other places. This was the "blind spot" noted before: no earlier sample had those keywords in entries. The four reports that roundtripped had no entry with them.
- **How it was found:** the reports were uploaded; the pure parse → render (no database) reproduced the failure. The order was then derived from all 228,665 entries: no pair of keywords came in both orders, giving *type, uid, gname, gid, mode, nlink, size, time, cksum | link, md5digest, sha1digest, ripemd160digest, flags, btime, atime, ctime, ptime, xattrsdigest, inode, acldigest*. After the fix, all 18 reports render byte-identically, and so do the 18 databases (dumped with Python DuckDB and rendered; the import was never at fault).
- **Tests:** `testdata/mtree_out/data_main_segment.txt` and `data_segment_root.txt` (real reports, whole) are in `SAMPLES` (pure render) and have DuckDB roundtrips, `roundtrip_data_main_segment` and `roundtrip_data_segment_root`; `keywords_are_written_in_the_order_of_a_real_report` needs no database. The pure ones fail with the old order. The two DuckDB ones are the first real-data test of `export` and have not run yet.
- **To do on the Mac:** `cargo build --release`, then the export loop of W2 again (no need to import again: the databases are right).
- **Still unconfirmed:** that `?` in a name is escaped as `\077`. None of the 18 reports has such a name. **`scripts/probe-escapes.sh` tests it** (part A; also W7 in part B): `cargo build --release && scripts/probe-escapes.sh`, as an ordinary user, no sudo, a few seconds. It makes a directory with names containing `? * [ ] \`, spaces, `'` and non-ASCII letters, reports it, checks import → export, then makes some of them unreadable and checks that the exclude lines of `mtree-exclude-disallowed-files` keep mtree away from them. Its flow was tested here against NetBSD's mtree (which differs: it does not escape `?` and does not honour `\\` in exclude lines), so a failure on the Mac is a finding, not necessarily a bug in the script.
- **Other keywords** the volume has not shown (`sha256digest`, `device`, `resident`...) are refused at import, by design.

### W5. The 'Macintosh HD' system volume (P2)
`check` says "Not checked" for `tree: /`. The question is whether a report of `/` has the firmlink problem: from `/` the firmlinks are reached by their usual names, so `..` should lead back to `/` **[inferred, never tested]**.
- **`scripts/probe-system-volume.sh` tests it** (`cargo build --release`, then `scripts/probe-system-volume.sh`, or `REPORT=mtree_out/macintosh_hd.txt scripts/probe-system-volume.sh` for a report you already have; it asks for sudo; making a new report takes as long as it did for the README). It shows where `..` leads from the firmlinks and their device numbers, whether the `..` test of `mtree-segments` finds any firmlink under `/` (and how many mount points the scan skipped), then runs `scripts/system-volume-checks.sql` on the imported report (a path twice, directories sharing an inode, entries with the root's inode: the signs of K1; the SQL was checked to fire on such damage), and compares the top-level names with `ls -A /`.
- **Decision to take from its output:** if everything passes, `check` needs no change and the README says that a report of `/` was verified this way; if not, `mtree-segments` can already segment `/` (it takes `-p /`; tested here on a Linux `/`, which has no firmlinks, and found none), and `check` should learn what the output shows.

### W6. Robustness of the path stack (P3)
`DirStack` only ever truncates the stack to a comment's path. Untested: reports from other mtree implementations (FreeBSD/NetBSD loop output), reports without `# path` comments (no correction), a hand-written comment naming a shallower directory right before a `..` (would truncate wrongly), names with trailing spaces (the trimmed comment no longer matches, so there is no correction). Add tests and decide what to do if the stack is non-empty at end of file (currently silent).

### W7. Appended exclude lines assume `fnmatch(3)` backslash escapes **[unverified on macOS]**
The tools append `\*`, `\?`, `\[`, `\\`. If Apple's mtree passes `FNM_NOESCAPE`, these lines never match. Repro: make `touch 'x[1]'`, let the tool exclude it, run mtree, see whether it still appears. Comments in exclude files: the FreeBSD 15.1 page allows them, an older page does not; the tools never write any.

### W8. `mtree-bisect` (P3)
Document the peeling procedure (K7); an `--also-exclude` option instead of editing `base-exclude.txt`; test several candidates at once; refresh the work copy when `-X` changes; reword the "does not fail" message.

### W9. Understand the mechanism and report it (P3)
Confirm that mtree steps back with `..` and where `-x` fails: `sudo fs_usage -w -f filesys mtree …` or `dtruss` on the two-entry repro of K2, look for `chdir`. Then file a report with Apple using `bisect_work/minimal.exclude`. Unknown whether later macOS versions behave the same.

### W10. Housekeeping
- README: "Not solved yet" is rewritten and `mtree-segments` is documented; revisit both once W2 has been run on the Mac. Peeling (K7) is still undocumented.
- README had no trailing newline: fixed.
- New code (`segments.rs`, `mtree-segments.rs`, `tests/segments.rs`) is clean under `clippy::pedantic` and `clippy::nursery` (Rust 1.97.1); `lib.rs` and the older binaries were not re-run. Pre-existing strict-clippy findings: `bail!("{}", USAGE)` at `duckdb-mtree.rs` lines 62 and 82, plus those in `lib.rs`.
- Run the DuckDB tests in CI; the sandbox cannot build bundled DuckDB.
- Behaviour on file names that are not valid UTF-8 (a whole volume can have them): check what `unvis` does **[unverified]**.
- Keywords other than those in `build_row` (for example `sha256digest`) fail the import by design.

## 3. Suggested order
W1 (items 2, 3, 5) → W4 `?` and W7 (`scripts/probe-escapes.sh`) → W5 (`scripts/probe-system-volume.sh`) → W6 / W8 → W9 → W10. W2 and W3 are closed.

## 4. Where things are
`src/disallowed.rs` (scanner, exclude file, ddmin), `src/firmlinks.rs` (list, `..` test, `check`), `src/segments.rs` (segments: pattern derivation, scan, run, verify, SQL, import script), `src/lib.rs` (parse, `DirStack`, render, load, export), `src/bin/{duckdb-mtree,mtree-exclude-disallowed-files,mtree-bisect,mtree-segments}.rs`, `src/tests/{roundtrip,paths,segments}.rs`, `testdata/mtree_out/loop_and_links.txt` (real excerpt: symlinks and the loop).
