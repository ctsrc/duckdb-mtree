# duckdb-mtree: remaining work and known issues

Environment of all observations: macOS Catalina 10.15.8, APFS, `mtree` shipped with macOS, Rust 1.100.1 / edition 2024.
Labels used below: **[observed]** seen on the machine, **[inferred]** follows from observations but the mechanism was not seen, **[unverified]** assumed, never run.

## 0. State of play

| Area | Status |
|---|---|
| `duckdb-mtree` import / export / roundtrip | Parse → render of a real 211,790,250-byte, 3.96 M-line, 710,800-entry data-volume report is byte-identical (tested without DuckDB, in a stub crate). The DuckDB-touching edits for the new `link` column were **not compiled or run** (bundled DuckDB would not build in the sandbox). |
| `duckdb-mtree check` | Done. Flags firmlink damage in a data-volume report. Verdict on the real report: `WRONG`, exit 3. |
| `mtree-exclude-disallowed-files`, `mtree-bisect` | Done and tested against a fake `mtree` on Linux. Firmlink detection has only been tested with symlink stand-ins. |
| A **correct** report of the data volume | **Not possible with the tools yet.** This is the main remaining item (W2). |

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
1. `cargo test --release`: runs the DuckDB roundtrips, including the new `roundtrip_loop_and_links` (checks `link` in `COLUMNS`, the load `params!`, `EXPORT_SQL`, `row.get(24)`).
2. K5 command above on the full 211 MB report: end-to-end test of the DuckDB path at scale, also timing and memory.
3. Firmlink detection on real firmlinks (the `..` test was only exercised with symlinks):
   ```zsh
   sudo target/release/mtree-exclude-disallowed-files -p /System/Volumes/Data/ -X <copy of exclude file>
   ```
   Expect `firmlinks: N directories …` then `matches /usr/share/firmlinks`. Any "found, but not in" / "in …, but not found" line means the detection or the list is wrong; send the output.
4. `mtree-bisect` top-level warning (`note: N top-level entries are firmlinks …`): never exercised on Linux.

### W2. Produce a correct data-volume report (P1, the point of the whole effort)
- **Motivation:** K1 and K2. Without it every Data-volume database is untrustworthy, whatever the loader does.
- **Approach:** main run with every firmlink excluded (`./Applications`, `./Library`, … and nested ones: `./usr/local`, `./usr/libexec/cups`, `./usr/share/snmp`, `./System/Library/Caches` and the other `System/Library/*` entries, `./System/Library/CoreServices/CoreTypes.bundle/Contents/Library`), then one run per firmlink with `-p /System/Volumes/Data/<target>`. Inside a segment `..` never leaves a firmlink. Take targets from `/usr/share/firmlinks`, cross-checked with the `..` test (`firmlinks::reconcile`).
- **Exclude files per segment:** patterns are relative to the start directory, so `./private/var/db/SystemKey` becomes `./var/db/SystemKey` for the `private` segment; patterns without `/` carry over; patterns for other segments are dropped. Nested firmlinks must be excluded from their parent segment.
- **Open detail, now answered:** mtree prints the start directory as an entry (`# .` then `.  type=dir …`, confirmed in the real report). A firmlink's own entry (mode, times, inode) therefore comes from its segment's `.` row, because the main run must exclude it (entering it, even with all children excluded, triggers K2).
- **Storage decision (pending):** one database per segment plus a generated SQL file that `ATTACH`es them and builds a combined view with full paths **(recommended; no schema change)**, versus a `segment` column in `mtree_entries` (changes `COLUMNS`, `Row`, export; `source_line` collides across segments).
- **Open questions:** should the tool run mtree itself or only emit a plan and the commands? Segments are big (`Users` ≈ 107 k entries, `private`, `Library`), so make them resumable. `Volumes` and `private/var/vm` contain mount points (`-x`). Check that a segment run is not affected by K3 (the system-volume loop should not occur).
- **Acceptance:** `duckdb-mtree check` on the main report is `OK` (no firmlinks present); every segment's `.` inode equals the inode of the firmlink as `stat` shows it on the Data volume; the combined view has no entry under `System/` or `usr/` that `ls` on the Data volume does not show.

### W3. Old databases (P2)
Choose: leave as is (documented in the README), or add a migration (`ALTER TABLE mtree_entries ADD COLUMN link VARCHAR`) or a tolerant `EXPORT_SQL`. Paths of loop reports cannot be repaired in place; those need re-import.

### W4. Settle the unconfirmed keyword order and `?` escape (P1, needs data)
- **Motivation:** your earlier sample reports apparently had no `flags` different from `/set`, so the wrong `flags` order was never caught; the same blind spot may hide other errors.
- **Unconfirmed:** where `flags` goes relative to `cksum`/digests; where `xattrsdigest` and `acldigest` go (the code puts them after `nlink`, before `size`, taken from the `/set` order, which is wrong for `flags`); that `?` is escaped as `\077`.
- **Repro/test:** make a report with the README `-K` list over a directory that has entries with non-default flags (`restricted`, `compressed`, `hidden`) and names containing `?`, then
  ```zsh
  duckdb-mtree r.txt r.duckdb && duckdb-mtree export r.duckdb | cmp - r.txt
  ```
  On a difference, the first differing line shows the order. A name with `?` can be made with `touch 'a?b'`.

### W5. Verify new reports and the 'Macintosh HD' volume (P2)
`check` says "Not checked" for `tree: /`. Examine the system-volume report for the same problem (it walks from `/`, where firmlinks are consistent, and has not been looked at) and decide whether `check` should cover it.

### W6. Robustness of the path stack (P3)
`DirStack` only ever truncates the stack to a comment's path. Untested: reports from other mtree implementations (FreeBSD/NetBSD loop output), reports without `# path` comments (no correction), a hand-written comment naming a shallower directory right before a `..` (would truncate wrongly), names with trailing spaces (the trimmed comment no longer matches, so there is no correction). Add tests and decide what to do if the stack is non-empty at end of file (currently silent).

### W7. Appended exclude lines assume `fnmatch(3)` backslash escapes **[unverified on macOS]**
The tools append `\*`, `\?`, `\[`, `\\`. If Apple's mtree passes `FNM_NOESCAPE`, these lines never match. Repro: make `touch 'x[1]'`, let the tool exclude it, run mtree, see whether it still appears. Comments in exclude files: the FreeBSD 15.1 page allows them, an older page does not; the tools never write any.

### W8. `mtree-bisect` (P3)
Document the peeling procedure (K7); an `--also-exclude` option instead of editing `base-exclude.txt`; test several candidates at once; refresh the work copy when `-X` changes; reword the "does not fail" message.

### W9. Understand the mechanism and report it (P3)
Confirm that mtree steps back with `..` and where `-x` fails: `sudo fs_usage -w -f filesys mtree …` or `dtruss` on the two-entry repro of K2, look for `chdir`. Then file a report with Apple using `bisect_work/minimal.exclude`. Unknown whether later macOS versions behave the same.

### W10. Housekeeping
- README: rewrite "Not solved yet" after W2; document peeling (K7).
- README has no trailing newline.
- Pre-existing strict-clippy findings: `bail!("{}", USAGE)` at `duckdb-mtree.rs` lines 62 and 82, plus those in `lib.rs`.
- Run the DuckDB tests in CI; the sandbox cannot build bundled DuckDB.
- Behaviour on file names that are not valid UTF-8 (a whole volume can have them): check what `unvis` does **[unverified]**.
- Keywords other than those in `build_row` (for example `sha256digest`) fail the import by design.

## 3. Suggested order
W1 → W4 (can run in parallel, both need only the Mac) → W2 → W5 → W3 / W6 / W7 → W8–W10.

## 4. Where things are
`src/disallowed.rs` (scanner, exclude file, ddmin), `src/firmlinks.rs` (list, `..` test, `check`), `src/lib.rs` (parse, `DirStack`, render, load, export), `src/bin/{duckdb-mtree,mtree-exclude-disallowed-files,mtree-bisect}.rs`, `src/tests/{roundtrip,paths}.rs`, `testdata/mtree_out/loop_and_links.txt` (real excerpt: symlinks and the loop).
