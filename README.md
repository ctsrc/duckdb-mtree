# `duckdb-mtree`

[![Crates.io](https://img.shields.io/crates/v/duckdb-mtree.svg)](https://crates.io/crates/duckdb-mtree)

Import and export mtree(8) file system reports
losslessly to/from DuckDB databases.

Developed and tested on macOS Catalina 10.15.8, with
all implementation work done by Claude and other LLMs.

End user? Read the [User's Guide](#users-guide).

## Project at a glance

### Binaries

| Program | Purpose |
|---|---|
| `duckdb-mtree` | `import` a report into DuckDB, `export` it back, `check` a report for firmlink damage |
| `mtree-segments` | make a **correct** report of the macOS data volume |
| `mtree-exclude-disallowed-files` | find paths mtree cannot read and add them to an exclude file |
| `mtree-bisect` | find which paths make mtree fail (diagnostic) |

## Testing on freshly installed macOS Catalina

Follow this to test and verify everything on a machine where the tools and
scripts have not been run before.

Counts and timings on a fresh machine will differ from the development Mac. What
matters is the `ok` lines, the `OK` / identical results, and the absence of
errors. Run everything from the repository root, as an ordinary user, and use
`sudo` only where a step says so. Build first and run the binary
(`sudo target/release/...`), never `sudo cargo run`.

Every step saves its output in `fresh-mac-results/`, so you can close the
Terminal window between steps. If you do, open a new one in the repository root
and set `KW` again (step 0.6). The commands print their exit status where it
matters, because the status of a pipe into `tee` is `tee`'s.

### 0. Prepare the machine (one time)

1. **Command Line Tools.** Run `xcode-select --install`, click through the dialog
   and wait for it to finish. This gives `git` and the C++ compiler that the
   bundled DuckDB build needs.

2. **Rust**, from <https://rustup.rs>, then open a new Terminal window. Check
   that `cargo --version` works. The project uses edition 2024, so rustc must
   be 1.85 or newer. Do not use `sudo` for it.

3. **The `duckdb` command-line client**, version 1.5.6 to match the crate, in
   `~/bin`, which is put first on `PATH` by your shell profile. Catalina's
   default shell is zsh, and Terminal starts login shells, so `~/.zprofile` is
   read; use your own profile file if you use another shell.

   ```zsh
   mkdir -p ~/bin
   grep -qs 'HOME/bin' ~/.zprofile || echo 'export PATH="$HOME/bin:$PATH"' >> ~/.zprofile
   ```

   Open a new Terminal window (or run `source ~/.zprofile`), then:

   ```zsh
   curl -L -o /tmp/duckdb.zip https://github.com/duckdb/duckdb/releases/download/v1.5.6/duckdb_cli-osx-amd64.zip
   unzip -o /tmp/duckdb.zip -d ~/bin && chmod +x ~/bin/duckdb
   rehash
   which duckdb && duckdb --version
   ```

   `rehash` makes zsh forget the commands it has remembered, so that it finds
   the one you just put in `~/bin` (in bash, use `hash -r`).

   `which` must print `$HOME/bin/duckdb`. Only ordinary-user commands run
   `duckdb` in this guide (the probe script and `combine.sql`); the `sudo`
   steps run `mtree` and this project's own binaries by explicit path. So
   `sudo`'s own `PATH` does not matter.

4. **Full Disk Access.** System Preferences → Security & Privacy → Privacy →
   Full Disk Access. Click the lock, add *Terminal*, then **quit and reopen
   Terminal**.

5. **Get the code.** Use the commit you intend to release, and note its hash;
   the scripts print it.

   ```zsh
   git clone https://github.com/ctsrc/duckdb-mtree.git && cd duckdb-mtree && git log -1 --oneline
   ```

6. **A variable used below**: the keywords every report needs. It lives only in
   the current Terminal window.

   ```zsh
   KW=cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type
   ```

7. **Record the machine**, so the results can be read in context (when the
   system was set up, how much memory it has, which versions were used):

   ```zsh
   mkdir -p fresh-mac-results
   {
     sw_vers; uname -m
     sysctl -n hw.model hw.memsize machdep.cpu.brand_string
     df -h /System/Volumes/Data
     stat -f 'setup finished: %SB' /var/db/.AppleSetupDone
     git log -1 --oneline; git status --short
     cargo --version; rustc --version; duckdb --version
   } 2>&1 | tee fresh-mac-results/00-machine.txt
   ```

### 1. Build and unit tests (no sudo)

```zsh
{ cargo build --release && cargo test --release; echo "exit status: $?"; } 2>&1 | tee fresh-mac-results/01-build-and-test.txt
```

The first build compiles DuckDB and takes a long time on an older Mac.

**Pass:** the build finishes and the test summary shows 0 failed. The count is
69 at the current HEAD (68 without the `import.sh` test). It must include
`roundtrip_data_main_segment` and `roundtrip_data_segment_root`.

### 2. Sample data: import and export (no sudo)

```zsh
{
  rm -f /tmp/a.duckdb
  target/release/duckdb-mtree import testdata/mtree_out/a.txt /tmp/a.duckdb
  target/release/duckdb-mtree export /tmp/a.duckdb | diff - testdata/mtree_out/a.txt && echo IDENTICAL
} 2>&1 | tee fresh-mac-results/02-sample-roundtrip.txt
```

**Pass:** `loaded 17 entries, 21 non-entry lines`, then `IDENTICAL`. (An import
refuses to reuse an existing database, which is why the block removes it
first.)

### 3. Escape handling and exclude lines (no sudo, seconds)

```zsh
scripts/probe-escapes.sh 2>&1 | tee fresh-mac-results/03-probe-escapes.txt
```

**Pass:** every line is `ok`, and it ends with 0 failures. It covers names with
glob characters, spaces and non-ASCII letters, the `?` to `\077` escape, and that
the exclude lines `mtree-exclude-disallowed-files` writes keep Apple's mtree
away from unreadable files.

### 4. The premise on this machine

```zsh
{
  python3 -c 'import os; os.chdir("/System/Volumes/Data/Applications"); os.chdir(".."); print(os.getcwd())'
  cat /usr/share/firmlinks
} 2>&1 | tee fresh-mac-results/04-premise.txt
```

**Expect:** the first prints `/`. That is the firmlink behaviour everything is
built around; if it prints anything else, stop. The second lists the
firmlinks: 18 on Catalina. One of them, `/AppleInternal`, does not exist on this
Mac, so the programs find 17.

### 5. The system volume (sudo, about 40 minutes on the development Mac)

```zsh
scripts/probe-system-volume.sh 2>&1 | tee fresh-mac-results/05-probe-system-volume.txt
```

It asks for the password once, at the start, and keeps sudo unlocked.

**Pass:** S1 and R1 to R7 are all `ok`, and the last line is
`All passed: from / no sign of the firmlink problem.` The entry count will
differ from 489,469. It also leaves `probe-system-volume/system.txt`, which
step 9 uses.

### 6. The data volume (sudo, the longest step)

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt my_excl_Data.txt
{ sudo target/release/mtree-segments --plan-only -p /System/Volumes/Data/ -X my_excl_Data.txt -w segments_work -- mtree -c -x -K $KW; echo "exit status: $?"; } 2>&1 | tee fresh-mac-results/06a-segments-plan.txt
```

**Pass:** it says `the firmlinks found match /usr/share/firmlinks` and lists
the segments, `main` plus one per firmlink.

Then the same command without `--plan-only`; it reuses the scan:

```zsh
{ sudo target/release/mtree-segments -p /System/Volumes/Data/ -X my_excl_Data.txt -w segments_work -- mtree -c -x -K $KW; echo "exit status: $?"; } 2>&1 | tee fresh-mac-results/06b-segments.txt
```

**Pass:** `exit status: 0`, every segment `ok` under `verifying:`, and the line
`main report: OK, no firmlink in it`. A fresh install has much less data
than the development Mac, where the scan took 20 minutes and mtree 40.

**Then give the work directory back to yourself.** `sudo` made it, so it is
owned by root, and the next steps, which run as an ordinary user, need to write
into it:

```zsh
sudo chown -R "$(id -u):$(id -g)" segments_work
```

### 7. The other two programs

`mtree-exclude-disallowed-files` appends to its exclude file, so it needs its
own copy:

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt my_excl_scan.txt
{ sudo target/release/mtree-exclude-disallowed-files -X my_excl_scan.txt -p /System/Volumes/Data/; echo "exit status: $?"; } 2>&1 | tee fresh-mac-results/07a-exclude-disallowed.txt
```

**Pass:** exit 0, a final `done: …` line, and the firmlinks it found reported as
matching `/usr/share/firmlinks`.

`mtree-bisect` can only be exercised properly when mtree fails, which a healthy
machine avoids on purpose; its search logic is covered by the Linux tests. On the
Mac, smoke-test the one thing it can do on a healthy tree:

```zsh
{
  rm -rf /tmp/bt /tmp/bt-work /tmp/bt-excl.txt
  mkdir -p /tmp/bt/a /tmp/bt/b && touch /tmp/bt/a/x /tmp/bt/b/y /tmp/bt-excl.txt
  target/release/mtree-bisect -p /tmp/bt -X /tmp/bt-excl.txt -w /tmp/bt-work -- mtree -c -x -K type; echo "exit status: $?"
} 2>&1 | tee fresh-mac-results/07b-bisect-smoke.txt
```

**Pass:** exit 1 with a message that the baseline run does not fail, so there is
nothing to bisect. That is the correct result.

### 8. Importing the segments and the combined view (no sudo)

```zsh
{
  sh segments_work/import.sh; echo "import.sh exit status: $?"
  ls segments_work/db
  duckdb -init segments_work/combine.sql -c "SELECT segment, count(*) FROM mtree_all GROUP BY 1 ORDER BY 2 DESC;"; echo "duckdb exit status: $?"
} 2>&1 | tee fresh-mac-results/08-import-and-combine.txt
```

**Pass:** one database per segment appears in `segments_work/db/` (each with a
`_staged.parquet` file beside it, which `import` leaves behind), and the query
lists every segment with a count. If `-c` together with `-init` misbehaves in
your client version, run `duckdb -init segments_work/combine.sql` and type the
query at the prompt.

If `import.sh` stops with `Permission denied`, the `chown` at the end of step 6
was skipped.

### 9. Everything at once, with memory (no sudo, about 15 minutes)

```zsh
scripts/verify-head.sh 2>&1 | tee fresh-mac-results/09-verify-head.txt
```

It uses `segments_work` from step 6 and `probe-system-volume/system.txt` from
step 5 by default.

**Pass:**

- B1, T1 and T2 are `ok`.
- I1 is `ok`, with N databases.
- E1 says `N of N identical`.
- L1 to L3 are `ok`.
- Peak memory shows numbers, not `n/a`. If it shows `n/a`, the script prints what
  `time` said instead.

### 10. Optional negative control: does `check` catch a wrong report?

```zsh
cp my_excl_Data.txt my_excl_plain.txt
[ -e /System/Volumes/Data/sw ] && echo ./sw >> my_excl_plain.txt
{
  ls -d /System/Volumes/Data/sw
  sudo mtree -c -x -X my_excl_plain.txt -K gname,btime,atime,ctime,ptime,inode,type -p /System/Volumes/Data/ > /tmp/data_plain.txt; echo "mtree exit status: $?"
  target/release/duckdb-mtree check /tmp/data_plain.txt; echo "check exit status: $?"
} 2>&1 | tee fresh-mac-results/10-negative-control.txt
```

This is the plain, unsafe way of making the report. **Expect** `WRONG` and
`check exit status: 3`, because mtree walks through the firmlinks and picks up
entries from the system volume. This was seen on the development Mac, but not
yet on a freshly installed machine. If it says `OK`, that is worth reporting.

The first line of the output is `ls` saying whether `/sw` exists. A top-level `sw`
directory (Fink's) makes a plain mtree run stop with
`mtree: sw: No such file or directory`, the old symptom, because it cannot find
`sw` after leaving a firmlink. The block therefore excludes `./sw` when it
exists, so that mtree can finish and the report can be checked. If `sw` exists
and the error still appears, report it.

### 11. Optional: install the published crate (no sudo, a long build)

`cargo install` builds in a temporary directory, where the repository's
`.cargo/config.toml` (which sets `CXXFLAGS=-std=c++17`) is not read. This tests
whether the published crate builds on the Mac without it. It installs the
published version, which may be older than the checkout.

```zsh
{ (cd /tmp && cargo install duckdb-mtree); echo "exit status: $?"; cargo install --list | grep duckdb-mtree; } 2>&1 | tee fresh-mac-results/11-cargo-install.txt
```

**Pass:** `exit status: 0`. If it fails, the error text in the file says why.

### What to send back

- `tar -cf fresh-mac-results.tar fresh-mac-results`: the output of every step.
- `tar -cf verify-head.tar verify-head`, only if a line in step 9 said `FAIL` or
  showed `n/a` for peak memory. The big database and export in that directory
  are deleted when everything passes; if a step failed they are kept and the
  archive will be large, so send only the `*.log` and `*.time` files and the
  hidden `.probe-*.time` files then.
- Anything that did not match "Pass" above.

Do not send `probe-system-volume/`, `segments_work/` or any report or database:
they are large, and the reports list every file on the machine.

### What the tests and scripts cover

- `cargo test --release`: the roundtrip tests load the sample reports in
  `testdata/mtree_out/` into `testdata/mtree_duckdb/`, export them and require
  identical text. `data_main_segment.txt` and `data_segment_root.txt` are whole
  real reports made by `mtree-segments`. `loop_and_links.txt` is an excerpt with
  symlinks and a directory mtree printed without a closing `..`. The
  `mtree-segments` tests need no database and no real firmlinks: directories
  stand in for firmlinks and a shell script for mtree, and one test runs the
  `import.sh` it writes. The path-stack tests in `src/tests/paths.rs` cover
  reports without comments, odd comments and reports that stop early.
- `scripts/probe-escapes.sh`: names with glob characters, spaces and non-ASCII
  letters survive import → export, and the exclude lines the scanner appends
  really keep mtree away from them. No sudo, takes seconds.
- `scripts/probe-system-volume.sh`: builds the system-volume exclude file, scans
  `/`, makes the report and tests it (nothing below the data volume, no path
  twice, no shared inodes, top-level names match `ls -A /`, `check`). Takes a
  long time and needs the `duckdb` command. `REPORT=<file>` tests an existing
  report; `EXCLUDE_DATA=0` shows what happens without the exclusions.
- `scripts/verify-head.sh`: the tests, then the checks that need real reports:
  `import.sh` and `export` of every segment database compared with its report,
  and import, `check` and export of one big report with time and peak memory.
  Settings are in the comment at the top of the script.

Status of what has and has not been run on a Mac: `REMAINING_WORK.md`.


## User's Guide

### Building

Building needs the Rust toolchain (<https://rustup.rs>).

```zsh
cargo build --release     # programs end up in target/release/
```

The first build compiles DuckDB and takes a long time on an older Mac.

### Quick start

Sample reports are in `testdata/mtree_out/`.

```zsh
target/release/duckdb-mtree import testdata/mtree_out/a.txt /tmp/a.duckdb
# loaded 17 entries, 21 non-entry lines
target/release/duckdb-mtree export /tmp/a.duckdb     # prints the report
```

```text
duckdb-mtree import <report|-> <out.duckdb> [parquet-stage-path]
duckdb-mtree export <in.duckdb> [out.mtree|-]
duckdb-mtree check [--firmlinks <file>] [--assume-data] <report|->
```

`import` may be left out. An import refuses to touch a database that already has
`mtree_entries`; delete the file or pick a new name. The staging Parquet file
(`mtree_staged.parquet` in the current directory by default) is left in place;
delete it if you do not need it.

### The database

- `mtree_entries`: one row per entry line, with the columns `source_line`,
  `path`, `entry_type`, `uid`, `gid`, `gname`, `mode`, `nlink`, `size`, `flags`,
  `inode`, `cksum`, `mtime_ns`, `btime_ns`, `atime_ns`, `ctime_ns`, `ptime_ns`,
  `md5digest`, `sha1digest`, `ripemd160digest`, `xattrsdigest`, `acldigest`
  (digests are `BLOB`) and `link` (decoded symlink target).
- `mtree_lines`: everything else (header, comments, blank lines, `/set`,
  `/unset`), verbatim, with `source_line` and `kind`.
- `path` is the full path from the report root, such as `./System/Volumes/Data`.
- Each `..` line is stored as a row with no `path` (needed to export the report
  again). `import` counts them in "loaded N entries"; filter with
  `WHERE path IS NOT NULL` when counting real entries.
- Every keyword in a report needs a column. A keyword without one (for example
  `sha256digest`) makes the import fail, so nothing is dropped silently. Names
  that do not decode to valid UTF-8 also make it fail; APFS names are UTF-8.
- Entry lines are regenerated on export in macOS mtree's layout. For reports made
  by macOS mtree with the options below, the exported text is byte-identical to
  the original. Reports from other sources export as equivalent text that may be
  laid out differently.

### Making reports on macOS

Grant *Full Disk Access* to *Terminal* (see step 0.4 of the test procedure above).
Run the tools with `sudo`, but build first and run the binary:
`sudo target/release/...`, not `sudo cargo run`.

All examples use these keywords (the `inode` keyword is required by
`mtree-segments`):

```zsh
KW=cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type
```

Catalina has two volumes: the read-only system volume `Macintosh HD`, and the
user data volume `Macintosh HD - Data`. Many data-volume directories
(`/Applications`, `/Library`, `/Users`, `/private`, `/usr/local`, … listed in
`/usr/share/firmlinks`) are **firmlinks**: shown in two places at once. This
breaks naive mtree runs, as described below.

#### System volume

```zsh
sudo mtree -c -x -X mtree_excl_macOS_Catalina_Macintosh_HD.txt \
  -K $KW -p / > mtree_out/macintosh_hd.txt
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
`duckdb-mtree check`. `scripts/probe-system-volume.sh` does all of this and tests
the result; on the development machine it gave 489,469 entries, `check` OK.

#### Data volume: `mtree-segments`

Do **not** run a plain `mtree -p /System/Volumes/Data`. After mtree leaves a
firmlink, `..` leads to `/` instead of the Data root, so later names are looked
up in the wrong directory. Names that exist on both volumes silently describe the
system volume, and names that exist only on the data volume can fail with
`mtree: sw: No such file or directory`.

`mtree-segments` avoids this by running mtree separately over the volume root
(firmlinks excluded) and over each firmlink, then verifying the reports.

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt my_excl_Data.txt
sudo target/release/mtree-segments \
  -p /System/Volumes/Data/ -X my_excl_Data.txt -w segments_work \
  -- mtree -c -x -K $KW
sudo chown -R "$(id -u):$(id -g)" segments_work   # sudo made it; you will use it
sh segments_work/import.sh                         # one database per segment
duckdb -init segments_work/combine.sql             # defines the view mtree_all
```

If it is interrupted, run the same command again. Details (resuming, exclude
patterns, the files in the work directory, exit status): see the rustdoc of
`mtree-segments`.

#### Reports that stop early: `mtree-exclude-disallowed-files`

mtree has no option to continue after an error such as
`mtree: SystemKey: Operation not permitted`; the report is cut short. This
program walks a tree once, reads one byte of every regular file, and appends every
path it cannot read or list to your exclude file, so the next mtree run does not
fail.

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt my_excl_Data.txt   # it appends to this copy
sudo target/release/mtree-exclude-disallowed-files -X my_excl_Data.txt -p /System/Volumes/Data/
```

#### Failures that depend on what else is walked: `mtree-bisect`

A diagnostic that runs the real mtree over smaller and smaller parts of a tree and
reports the smallest set of paths that still makes it fail. It was built to track
down the `sw` failure above, which `mtree-segments` now avoids.

```zsh
sudo target/release/mtree-bisect -p /System/Volumes/Data/ -X my_excl_Data.txt \
  -w bisect_work -k ./sw -- mtree -c -x -K $KW
```

### Checking a report

```zsh
duckdb-mtree check mtree_out/macintosh_hd_data.txt
duckdb-mtree export db.duckdb | duckdb-mtree check -      # check a database
```

The verdict is `OK`, `POSSIBLY AFFECTED`, `WRONG` or `Not checked`; the exit
status is 0, 3, 3 and 4. `OK` is not proof. See the rustdoc of `duckdb-mtree` for
what is examined.

### Memory

`import`, `export` and `check` read the whole report into memory. Measured on
one report, the 227 MiB report of the system volume (489,469 entries), on a
MacBook Pro (MacBookPro9,2, Mid 2012) with 16 GiB of memory and macOS 10.15.8:

| Command | Time | Peak memory |
|---|---|---|
| `import` | 19 s | 1301 MiB (5.7 times the report) |
| `export` | 13 s | 880 MiB (3.9 times the report) |
| `check` | 9 s | 634 MiB (2.8 times the report) |

Plan for about six times the size of the report when you import. Reports made by
`mtree-segments` are small: the largest segment report of the data volume in the same
test was 65 MiB (`Users`), and importing all 18 segment reports took 13 s with a
peak of 389 MiB.

### Reference documentation

The details of each program are in the rustdoc at the top of its source file in
`src/bin/`. To read them rendered:

```zsh
cargo doc --no-deps --open     # the library, mtree-segments, mtree-exclude-disallowed-files, mtree-bisect
cargo doc --no-deps --bin duckdb-mtree --target-dir target/doc-cli --open     # duckdb-mtree
```

`duckdb-mtree` has the same name as the library, so Cargo leaves it out of a plain
`cargo doc`, and documenting it by itself prints a harmless "output filename
collision" warning. That is why it gets its own target directory.

## License

CC0 1.0 Universal.

<https://creativecommons.org/publicdomain/zero/1.0/>
