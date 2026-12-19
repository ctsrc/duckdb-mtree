# `duckdb-mtree`

[![Crates.io](https://img.shields.io/crates/v/duckdb-mtree.svg)](https://crates.io/crates/duckdb-mtree)

Load an mtree(8) report losslessly into a DuckDB database, and write it back out.

Developed and tested on macOS Catalina 10.15.8 with Apple's `mtree`. Other macOS
versions and other mtree implementations have not been tried. Building needs the
Rust toolchain (<https://rustup.rs>).

| Program | Purpose |
|---|---|
| `duckdb-mtree` | `import` a report into DuckDB, `export` it back, `check` a report for firmlink damage |
| `mtree-segments` | make a **correct** report of the macOS data volume |
| `mtree-exclude-disallowed-files` | find paths mtree cannot read and add them to an exclude file |
| `mtree-bisect` | find which paths make mtree fail (diagnostic) |

```zsh
cargo build --release     # programs end up in target/release/
cargo test --release
```

## Quick start

Sample reports are in `testdata/mtree_out/`.

```zsh
cargo run --release -- import testdata/mtree_out/a.txt testdata/mtree_duckdb/a.duckdb
# loaded 17 entries, 21 non-entry lines
cargo run --release -- export testdata/mtree_duckdb/a.duckdb     # prints the report
```

`import` is optional: `duckdb-mtree <report> <out.duckdb>` works too.

```text
duckdb-mtree import <report|-> <out.duckdb> [parquet-stage-path]
duckdb-mtree export <in.duckdb> [out.mtree|-]
duckdb-mtree check [--firmlinks <file>] [--assume-data] <report|->
```

An import refuses to touch a database that already has `mtree_entries`; delete
the file or pick a new name. The report is staged through a Parquet file
(default `mtree_staged.parquet` in the current directory).

## The database

- `mtree_entries`: one row per entry line, with the columns `source_line`,
  `path`, `entry_type`, `uid`, `gid`, `gname`, `mode`, `nlink`, `size`, `flags`,
  `inode`, `cksum`, `mtime_ns`, `btime_ns`, `atime_ns`, `ctime_ns`, `ptime_ns`,
  `md5digest`, `sha1digest`, `ripemd160digest`, `xattrsdigest`, `acldigest`
  (digests are `BLOB`) and `link` (decoded symlink target).
- `mtree_lines`: everything else (header, comments, blank lines, `/set`,
  `/unset`), verbatim, with `source_line` and `kind`.
- Every keyword in a report needs a column. A keyword without one (for example
  `sha256digest`) makes the import fail, so nothing is dropped silently.
- `path` is the full path from the report root, such as `./System/Volumes/Data`.
  It is built from the open directories; each `..` closes one. mtree omits the
  closing `..` after a directory it recognises as a loop, so the importer also
  follows the `# ./a/b` comments mtree writes and corrects the stack from them.
- Each `..` line is stored as a row with no `path` (needed to export the report
  again). `import` counts them in "loaded N entries"; filter with
  `WHERE path IS NOT NULL` when counting real entries.
- Names that do not decode to valid UTF-8 make the import fail. APFS names are
  UTF-8.
- A database made before the `link` column existed cannot be exported;
  re-import its report.

### Export

Entry lines are not stored; they are regenerated in macOS mtree's layout (name
padding, ` \` wrapping, keyword order, only keywords that differ from the `/set`
defaults). For reports made by macOS mtree with the options below, the exported
text is byte-identical to the original; `cargo test` checks this. Reports from
other sources export as equivalent text that may be laid out differently.

## Making reports on macOS

Grant *Full Disk Access* to *Terminal* (System Preferences → Security & Privacy
→ Privacy → Full Disk Access, add *Terminal*, then restart it). Run the tools
with `sudo`, but build first and run the binary: `sudo target/release/...`, not
`sudo cargo run`.

All examples use these keywords (the `inode` keyword is required by
`mtree-segments`):

```text
-K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type
```

Catalina has two volumes: the read-only system volume `Macintosh HD`, and the
user data volume `Macintosh HD - Data`. Many data-volume directories
(`/Applications`, `/Library`, `/Users`, `/private`, `/usr/local`, … listed in
`/usr/share/firmlinks`) are **firmlinks**: shown in two places at once. This
breaks naive mtree runs, as described below.

### System volume

```zsh
sudo mtree -c -x -X mtree_excl_macOS_Catalina_Macintosh_HD.txt \
  -K <keywords above> -p / > mtree_out/macintosh_hd.txt
```

The sample exclude file leaves out `.fseventsd`, `./System/Volumes/Data` and the
18 Catalina firmlinks. The data volume must be excluded explicitly: on 10.15.8,
`/` and `/System/Volumes/Data` have the same device number, so `-x` does not
stop mtree. On another macOS version, build the file yourself:

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD.txt mtree_excl_Macintosh_HD.txt   # or start empty
echo ./System/Volumes/Data >> mtree_excl_Macintosh_HD.txt
awk -F'\t' '$1 ~ /^\// { print "." $1 }' /usr/share/firmlinks >> mtree_excl_Macintosh_HD.txt
```

If mtree stops with a permission error, extend the file with
`mtree-exclude-disallowed-files` (below). Check the result with
`duckdb-mtree check`. `scripts/probe-system-volume.sh` does all of this and
tests the result; on the test machine it gave 489,469 entries, `check` OK.

### Data volume: `mtree-segments`

Do **not** run a plain `mtree -p /System/Volumes/Data`. After mtree leaves a
firmlink, `..` leads to `/` instead of the Data root, so later names are looked
up in the wrong directory. Names that exist on both volumes silently describe
the system volume (in one real report two thirds of the entries were under `System`, which the data volume holds almost nothing of), and names that exist only on the
data volume can fail with `mtree: sw: No such file or directory`.

`mtree-segments` avoids this: inside a tree that starts at a firmlink, `..`
never leaves it. It finds the firmlinks, then runs mtree separately over `main`
(the volume root, firmlinks excluded) and over each firmlink (`-p
/System/Volumes/Data/<firmlink>`; nested firmlinks are segments too).

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt my_excl_Data.txt
sudo target/release/mtree-segments \
  -p /System/Volumes/Data/ -X my_excl_Data.txt -w segments_work \
  -- mtree -c -x -K <keywords above>
```

Do not put `-p`, `-X` or `sudo` in the command after `--`. `--plan-only` stops
after the scan. Steps: scan (reads a byte of every file; about 20 minutes on the
test machine), run mtree per segment (about 40 minutes there), verify, write
`import.sh` and `combine.sql`.

- **Verification:** each report's first entry (`.`) must have the inode that
  `stat` shows for the firmlink, and the `main` report must pass `check`.
- **Resuming:** run the same command again. Finished scans and reports are
  kept; a failed segment leaves only `stderr.txt`. Delete a segment's
  `report.mtree` (and `scan.done`) to redo it. Finished steps are not checked
  for staleness, so use a fresh work directory if the volume or exclude file
  changed.
- **Your exclude file:** patterns without `/` apply to every segment;
  patterns with `/` are rewritten relative to the segment they point into.
- **Combining:** `sh segments_work/import.sh` imports each report into its own
  database; `duckdb -init segments_work/combine.sql` attaches them read-only
  and defines the session view `mtree_all` (columns `segment` and the full
  `path`, `..` rows left out). `source_line` is unique only together with
  `segment`.
- Exit status: 0 done, 1 error or failed segment, 2 bad arguments, 3 a report
  did not verify.

### Reports that stop early: `mtree-exclude-disallowed-files`

mtree has no option to continue after an error such as
`mtree: SystemKey: Operation not permitted`; the report is cut short. This tool
walks a tree once, reads one byte of every regular file, and appends every path
it cannot read or list to your exclude file, so the next mtree run does not
fail.

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt my_excl_Data.txt   # it appends to this copy
sudo target/release/mtree-exclude-disallowed-files -X my_excl_Data.txt -p /System/Volumes/Data/
```

It does not cross file systems, honours existing patterns, escapes glob
characters in what it adds, never edits existing lines, and can be rerun (an
unchanged tree adds nothing). `ENOENT` is reported but not excluded. Firmlinks
are listed, not excluded. It may trigger iCloud downloads of evicted files.
Exit status: 0 done, 1 walk abandoned, 2 bad arguments.

### Failures that depend on what else is walked: `mtree-bisect`

Runs the real mtree over smaller and smaller parts of a tree (delta debugging)
and reports the smallest set of paths that still makes it fail, plus a
`minimal.exclude` that reproduces the failure quickly. It was built to track
down the `sw` failure above, which `mtree-segments` now avoids.

```zsh
sudo target/release/mtree-bisect -p /System/Volumes/Data/ -X my_excl_Data.txt \
  -w bisect_work -k ./sw -- mtree -c -x -K <keywords>
```

`-k` keeps a top-level entry in every round; `-m text` counts only failures whose
stderr contains `text`. A round fails if mtree exits non-zero or writes
anything to stderr. State is in `-w`; rerun the same command to resume. To look
for a *second* culprit, append the first to `bisect_work/base-exclude.txt` and
rerun; "the baseline run does not fail" then means nothing else triggers it.
`mtree-bisect -h` lists the options.

## Checking a report: `duckdb-mtree check`

```zsh
duckdb-mtree check mtree_out/macintosh_hd_data.txt
duckdb-mtree export db.duckdb | duckdb-mtree check -      # check a database
```

- Report of the **data volume** (header `tree: /System/Volumes/Data`, or
  `--assume-data`): lists the firmlinks present, the first entry after each,
  and entries found where the volume holds only firmlinks (for example
  `usr/standalone`, since `usr` holds only `libexec`, `local`, `share`).
- Report of **`/`**: checks only that nothing lies below `System/Volumes/Data`.
- Verdicts: `OK`, `POSSIBLY AFFECTED`, `WRONG`, `Not checked`. Exit status 0 for
  `OK`, 3 for `POSSIBLY AFFECTED` or `WRONG`, 4 for `Not checked`, 1 for any
  other failure.
- `OK` is not proof. The firmlink list is read from `/usr/share/firmlinks`
  (`--firmlinks <file>` for a copy from another machine) and is the one of the
  machine it comes from.
- `check` reads the whole report into memory and ignores keywords that have no
  column.

## Probe scripts

Run from the repository root after `cargo build --release`; each prints one
`ok` or `FAIL` line per check.

- `scripts/probe-escapes.sh`: names with glob characters, spaces and non-ASCII
  letters survive import → export, and the exclude lines the scanner appends
  really keep mtree away from them. No sudo, takes seconds.
- `scripts/probe-system-volume.sh`: builds the system-volume exclude file, scans
  `/`, makes the report and tests it (nothing below the data volume, no path
  twice, no shared inodes, top-level names match `ls -A /`, `check`). Takes a
  long time and needs the `duckdb` command. `REPORT=<file>` tests an existing
  report; `EXCLUDE_DATA=0` shows what happens without the exclusions.

## Tests

`cargo test --release`. The roundtrip tests load the sample reports in
`testdata/mtree_out/` into `testdata/mtree_duckdb/`, export them and require
identical text. `data_main_segment.txt` and `data_segment_root.txt` are whole
real reports made by `mtree-segments`. `loop_and_links.txt` is an excerpt with
symlinks and a directory mtree printed without a closing `..`. The
`mtree-segments` tests need no database and no real firmlinks: directories stand
in for firmlinks and a shell script for mtree. The path-stack tests in
`src/tests/paths.rs` cover reports without comments, odd comments and reports that
stop early.

`scripts/verify-head.sh` runs the tests and then the checks that need real
reports on a Mac: `import.sh` and `export` of every segment database compared with
its report, and import, `check` and export of one big report with time and peak
memory. Settings are in the comment at the top of the script. Status of what has
and has not been run on a Mac: `REMAINING_WORK.md`.

## License

ISC.
