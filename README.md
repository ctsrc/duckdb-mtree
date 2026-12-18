# `duckdb-mtree`

[![Crates.io](https://img.shields.io/crates/v/duckdb-mtree.svg)](https://crates.io/crates/duckdb-mtree)

Load an mtree(8) report losslessly into a DuckDB database.

Developed on macOS Catalina version 10.15.8 using
Rust stable toolchain version 1.100.1
(cargo 1.100.1 (3acc79c0c 2026-11-05) + rustc 1.100.1 (20ddd0171 2026-11-25)).

You'll need the Rust toolchain to build from source –
get it from the official site at <https://rustup.rs>.

## Full Disk Access

On macOS Catalina, in order for mtree to read all files
in 'Macintosh HD - Data' as described below, you must first grant
*Full Disk Access* to *Terminal* and close and reopen *Terminal*.

1. Open *System Preferences*
2. Navigate to *Security & Privacy* → *Privacy* → *Full Disk Access*.
3. Click the lock in the bottom left corner to make changes.
4. Authenticate.
5. Click the + sign under the list of applications to add an application.
6. Browse to *Applications* → *Utilities* and select *Terminal*.
7. Quit the *Terminal* application if it's already running, and reopen it.

After you have finished running the mtree commands, you may revoke
the *Full Disk Access* permission for *Terminal* if you wish. Just
remember to reenable it again each time you want to run mtree over
'Macintosh HD - Data' if you decide to revoke it after each run.

## Preparing mtree reports

mtree(8) ships included by default on macOS, FreeBSD,
and on some other operating systems too.

Consult the manual pages of mtree(8) and mtree(5) on your system,
or read them online, for the full set of available options of mtree(8)
and the file format description provided by mtree(5) respectively.

Here for example are the man pages for mtree(8) and mtree(5)
from FreeBSD:

- <https://man.freebsd.org/cgi/man.cgi?mtree(8)>
- <https://man.freebsd.org/cgi/man.cgi?mtree(5)>

### 'Macintosh HD' read-only system volume

On a macOS system, create a full mtree report of the whole root file system,
without descending below mount points:

```zsh
sudo mtree \
  -c \
  -x \
  -X mtree_excl_macOS_Catalina_Macintosh_HD.txt \
  -K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type \
  -p / \
  > mtree_out/macintosh_hd.txt
```

where `mtree_excl_macOS_Catalina_Macintosh_HD.txt` is
the sample mtree exclude file included in this repository
for use on macOS Catalina systems when running mtree over
the read-only system volume 'Macintosh HD'.

**On macOS 10.15.8 this command does not give a report of the system volume.**
`-x` only works if the data volume has another device number than `/`. There,
`stat -f %d / /System/Volumes/Data /Applications` prints the same number three
times, so mtree walks into `/System/Volumes/Data`. (Other versions were not
tried.) There the firmlinks threw it off as described
under "Firmlinks on the Data volume": the report held the data volume
twice (once by the firmlink names, once below `System/Volumes/Data`), the
directory `System/Volumes/Data/System` held what `/System` holds
(473,950 entries), and mtree stopped at `SystemKey` ("Operation not
permitted"), so the report was cut short. `duckdb-mtree check` recognises
such a report (exit status 3).

What is needed is an exclude file that leaves out the data volume and its
firmlinks. From `/` the firmlinks themselves are not a problem (`..` leads
back to `/`), but they are the data volume's files, which belong to the other
report:

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD.txt mtree_excl_Macintosh_HD.txt
echo ./System/Volumes/Data >> mtree_excl_Macintosh_HD.txt
awk -F'\t' '$1 ~ /^\// { print "." $1 }' /usr/share/firmlinks >> mtree_excl_Macintosh_HD.txt
```

Then add the paths mtree cannot read with `mtree-exclude-disallowed-files`
(see below), run the `mtree` command above with that exclude file, and check
the result with `duckdb-mtree check`. `scripts/probe-system-volume.sh` does
all of this and tests the result (see "Probing how mtree behaves"). On
macOS 10.15.8 it gave a report of 489,469 entries in 23 minutes, with no
error, nothing below `System/Volumes/Data`, no path twice, and `check` said OK.

The provided sample exclude file tells mtree to ignore
`.fseventsd`, the data volume `System/Volumes/Data` and the 18 firmlinks
of macOS Catalina (`/usr/share/firmlinks`; a test keeps the file in step
with that list). On another macOS version, make the file with the recipe above.

The naming of the above exclude file and output file reflect
the fact that macOS by default names read-only system volume
that macOS itself is installed on `Macintosh HD`,
unless the user has renamed it to something else.

### 'Macintosh HD - Data' user data volume

Similarly to what we do for the read-only system volume above,
we do the following to make an mtree report for the user data volume.

```zsh
sudo mtree \
  -c \
  -x \
  -X mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt \
  -K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type \
  -p /System/Volumes/Data/ \
  > mtree_out/macintosh_hd_data.txt
```

where `mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt` is
the sample mtree exclude file included in this repository
for use on macOS Catalina systems when running mtree over
the user data volume 'Macintosh HD - Data'.

**This report is not reliable**, because of the firmlinks on that volume.
See "Firmlinks on the Data volume" below, and use `mtree-segments`
to make the report instead.

### Firmlinks on the Data volume

#### The problem

On macOS Catalina and later, a number of directories on the user data volume
are *firmlinks*: the system shows each of them in two places at once, for
example `/Applications` and `/System/Volumes/Data/Applications`. The list is
in `/usr/share/firmlinks`. It includes `/Applications`, `/Library`, `/Users`,
`/Volumes`, `/private`, `/usr/local` and a few directories under
`/System/Library`.

Stepping out of a firmlink with `..` does not lead back to the directory it
was entered from. For `/System/Volumes/Data/Applications` it leads to `/`:

```zsh
python3 -c 'import os; os.chdir("/System/Volumes/Data/Applications"); os.chdir(".."); print(os.getcwd())'
```

```text
/
```

mtree walks a tree using relative names, and appears to step back out of
each directory with `..`. After it has left a firmlink, the names it visits
next are looked up in the wrong directory. Two things were seen on macOS
Catalina 10.15.8, with `-x` in use:

- A name that exists only on the data volume fails to resolve. With
  `/System/Volumes/Data/sw`, mtree stopped with
  `mtree: sw: No such file or directory`, although `sw` is there and mtree
  has no trouble with it when run on it alone. `mtree-bisect` narrowed this
  down to `Applications` and `sw`: the failure happened whenever mtree had
  walked `Applications` before `sw`.
- A name that exists in both places silently describes the wrong one. A
  report of `/System/Volumes/Data` contained
  `./usr/standalone/i386/SecureBoot.bundle`. That path is on the read-only
  system volume. The data volume's `usr` holds only `libexec`, `local` and
  `share`. In the same report the entry `System/Volumes/Data` has the same
  inode as the report's own root directory `.`: mtree had walked into the
  system volume's `/System`, found the data volume mounted in it, and
  recognised a loop. (Of the 710,800 entries of that report, 473,941 were
  under `System`.)

So a report of `/System/Volumes/Data` made with a plain `mtree -p` is not
to be trusted, whether or not mtree reported an error. The report of the
'Macintosh HD' system volume walks from `/`, and has not been examined for
this.

#### Checking a report

`duckdb-mtree check` looks at a report of the data volume for signs of the
problem:

```zsh
duckdb-mtree check mtree_out/macintosh_hd_data.txt
```

To check a database, export it into the check:

```zsh
duckdb-mtree export mtree_duckdb/macintosh_hd_data.duckdb | duckdb-mtree check -
```

`check` only reads the structure of the report, so it also reads reports that
`import` would refuse. Keywords for which the database has no column are
ignored.

The report is only examined if its header says it was made from
`/System/Volumes/Data`, because the list of firmlinks describes that volume.
Use `--assume-data` for a report without such a header. The list is read
from `/usr/share/firmlinks`. If the report was made on another machine,
copy that file from it and name it with `--firmlinks <file>`.

A report of the system volume, with `tree: /`, is examined for one thing:
whether mtree walked into `/System/Volumes/Data` (see "'Macintosh HD'
read-only system volume" above). If entries below it are found the report is
wrong and the exit status is 3; if not, the report is `OK`.

For a report of the data volume, it reports:

- the firmlink directories that appear in the report;
- the first entry that follows one of them, since every entry from there on
  was looked up after mtree had left a firmlink;
- entries found where the data volume holds nothing but firmlinks. The
  directories that lead to a firmlink, such as `usr` for `usr/local`, have
  no other contents on the data volume, so anything else found there most
  likely came from the system volume. A stray file placed there by hand would
  be listed too. The total of these entries and everything below them is
  given as a share of the report.

mtree does not write a closing `..` after a directory it recognises as a
loop, such as the `System/Volumes/Data` above. A reader that counts `..` lines
then places every later entry one level too deep. `duckdb-mtree` takes the real
path from the `# ./path` comments that mtree writes before each directory and
before its `..`, so neither `check` nor the paths in the database are thrown
off. See "Paths" below.

For example (illustrative):

```text
tree:     /System/Volumes/Data
entries:  11

firmlink directories in the report: 3
  Applications  (line 16)
  Library  (line 22)
  usr/local  (line 29)

mtree left the firmlink Applications and went on at line 22.
The 7 entries from there on were looked up after that, and may have
been resolved in the wrong directory.

entries where the data volume has nothing but firmlinks: 1
  usr/standalone  (line 33, 2 entries below)
  together with what is below them: 3 of 11 entries (27.2%)

WRONG: the report contains entries that should not exist on the data volume.
They most likely come from the system volume.
```

The verdict is one of:

- `OK`: no firmlink directory is followed by other entries in the report.
- `POSSIBLY AFFECTED`: the walk went through firmlinks. Nothing shows that
  an entry is wrong, but that cannot be ruled out.
- `WRONG`: the report contains entries that should not be on the data volume.
- `Not checked`: the report is not of the data volume.

The exit status is 0 for `OK`, 3 for `POSSIBLY AFFECTED` or `WRONG`, and 4
when the report was not checked. Any other failure exits with status 1.

`OK` is no proof that the report is right. The check only recognises the
signs described above.

#### Finding firmlinks on a live volume

`mtree-exclude-disallowed-files` and `mtree-bisect` test every directory
they scan: a directory is a firmlink if `..` from it does not lead to the
directory that contains it. This does not rely on the list, so it also finds
firmlinks nested deeper, such as `usr/local`.

- `mtree-exclude-disallowed-files` lists the firmlinks it found. When the
  tree is `/System/Volumes/Data`, it also compares them with
  `/usr/share/firmlinks` and prints the differences. Firmlinks are listed
  only; they are not added to the exclude file, because they can be read.
- `mtree-bisect` writes the firmlinks it found to `scan-report.txt` (when it
  runs the scan), warns at the start if top-level entries are firmlinks, and
  marks a result that is a firmlink, or lies inside one.

A directory that cannot be searched cannot be tested. The summary line says
how many.

#### What to do about it

Do not let mtree walk a firmlink. `mtree-segments` (next section) makes the
report of the data volume as several reports, one per firmlink, and puts them
together again in DuckDB. Until you have done that, treat a plain report of
`/System/Volumes/Data` as unreliable and use `duckdb-mtree check` on the ones
you have.

### A correct report of the data volume: `mtree-segments`

#### What it does

Inside a tree that starts at a firmlink, `..` never leaves the firmlink, so
mtree is not thrown off. `mtree-segments` therefore splits the volume into
*segments*:

- `main`: the root of the volume, with every firmlink excluded;
- one segment for every firmlink, walked with `-p /System/Volumes/Data/<firmlink>`;
- a firmlink inside a firmlink is excluded from the one it is in, and is a
  segment in its turn.

It finds the firmlinks itself, with the `..` test described above, and
compares them with `/usr/share/firmlinks`. The steps:

1. **Scan.** Every segment is walked like `mtree-exclude-disallowed-files`
   does: one byte of every regular file is read, no file-system boundary is
   crossed, and every path that cannot be read goes into the segment's own
   exclude file. A firmlink is noted and not entered. Your exclude file is only
   read; its patterns are translated for each segment (see below).
2. **Run.** mtree is run over the main segment, then over every firmlink, with
   the command you give. Standard output becomes the segment's report.
3. **Verify.** The first entry of each report is the directory mtree started
   in, `.`. Its inode must be the inode that `stat` shows for the firmlink; if
   not, mtree did not start where it was told to. The report of the main
   segment is also run through `duckdb-mtree check`, and has to be `OK`.
4. **Combine.** Two files are written for DuckDB, see "Putting the segments
   together" below.

#### How to use it

Build with `cargo build --release`, then run the program with the same
privileges as mtree. The command after `--` is the one you would give mtree,
without `-p` and `-X`, which are added for every segment:

```zsh
sudo target/release/mtree-segments \
  -p /System/Volumes/Data/ \
  -X my_excl_Macintosh_HD_Data.txt \
  -w segments_work \
  -- mtree \
       -c \
       -x \
       -K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type
```

- `-p root` is the volume.
- `-X file` is your exclude file, for example a copy of the sample one. It is
  never modified.
- `-w dir` is the work directory, which holds everything and lets the program
  resume.
- `--plan-only` (optional) stops after the scan and shows the segments.
- Ask mtree for `inode`, or the reports cannot be verified.
- Run `sudo` on `mtree-segments`, and do not put `sudo` in the command.
- As with `mtree-bisect`, a run counts as failed if mtree exits with an error
  or writes anything to stderr.

Progress goes to stderr. From a run over a Catalina data volume (long names
shortened with `...`):

```text
the firmlinks found match /usr/share/firmlinks

18 segments:
  main                      .   (leaves out ./Applications, ./Library, ./Users, ...)
  seg-Applications          ./Applications
  seg-Library               ./Library
  seg-System%2FLibrary%2FAssets  ./System/Library/Assets
  ...
  seg-usr%2Flocal           ./usr/local
  seg-usr%2Fshare%2Fsnmp    ./usr/share/snmp

[0:00:15] 2/18 seg-Applications: done in 0:00:15
[0:37:01] 11/18 seg-Users: done in 0:29:42
...
verifying:
  main                      ok (root inode 1152921500311879682)
  seg-Applications          ok (root inode 91788)
  ...
main report: OK, no firmlink in it (14 entries)
```

The scan of that volume took 20 minutes, which is the time of a read of every
file, and mtree 39 minutes, most of it in `Users`.

The exit status is 0 when everything is done, 1 on an error or when a segment
failed, 2 for bad arguments, and 3 when a report did not verify.

#### Resuming

Everything is kept in the work directory, and every step is skipped when it
has been done. Run the same command again after an interruption, or after a
segment failed: scans that finished are not repeated, and reports that exist
are kept. A segment whose run failed has no `report.mtree`, only the mtree
errors in its `stderr.txt`. To redo a segment, delete its `report.mtree`; to
scan it again as well, delete its `scan.done`. A work directory belongs to one
`-p`; the program refuses to use it for another.

| File in `<work>/segments/<name>/` | Contents |
| --- | --- |
| `exclude.txt` | your patterns as they apply to the segment, plus the paths the scan found unreadable |
| `children.txt` | the firmlinks directly inside the segment |
| `scan-report.txt` | every error the scan met, including `ENOENT` ones |
| `scan.done` | marker that the scan finished, with what it counted |
| `run-exclude.txt` | `exclude.txt` plus the firmlinks inside; what mtree is given |
| `report.mtree` | the finished report |
| `stderr.txt` | what mtree wrote to stderr |

The segment `main` is the root. A firmlink `usr/local` is in `seg-usr%2Flocal`:
everything but letters, digits and `._-` in the path is written `%XX`.

#### Your exclude file in a segment

mtree matches a pattern that contains a `/` against the path relative to the
directory it starts in, and any other pattern against the name alone. A
segment starts somewhere else, so the program rewrites the patterns for it:

- a pattern without `/`, such as `.DS_Store`, is used unchanged;
- a pattern with `/` is used in the segment it points into, relative to that
  segment: in `seg-private`, `./private/var/db/SystemKey` becomes
  `./var/db/SystemKey`. Wildcards in the first components work, one component at
  a time;
- other patterns are left out of the segment.

A firmlink that your exclude file excludes is not a segment: it is not walked.

#### Putting the segments together

The program writes two files to the work directory. They are written
last, after every segment has been run.

`import.sh` imports each report into its own database with `duckdb-mtree`
(an existing database of the same name is replaced):

```zsh
sh segments_work/import.sh
```

A segment's database holds paths relative to the segment: its own root is
`.`, which is the firmlink itself, mode, times and inode as the segment's
mtree saw them. It can be exported on its own with `duckdb-mtree export`.

`combine.sql` attaches the databases, read-only, and defines the view
`mtree_all` over all of them, with the column `segment` and the path of the
whole volume in `path` (the segment's root `.` becomes, for example,
`./Applications`):

```zsh
duckdb -init segments_work/combine.sql
```

```sql
SELECT segment, count(*) FROM mtree_all GROUP BY segment ORDER BY 2 DESC;
```

The view has the entries only. A segment's database also has rows without a
path, one for every `..` line that closes a directory, which are there so that
the report can be exported again; `duckdb-mtree` counts them in "loaded N
entries". They are left out of the view, so `count(*)` over it is smaller than
the sum of those numbers by the number of directories.

`source_line` is the line in the segment's own report, so it is only unique
together with `segment`. The view exists only in the session that read the
file, because a stored view could not find the attached databases again.

### When mtree stops early: `mtree-exclude-disallowed-files`

#### When to use it

Sometimes mtree stops before it has walked everything, and the report
is left incomplete. It prints an error such as

```text
mtree: SystemKey: Operation not permitted
```

and exits. This happens when mtree meets a file or directory that it is
not allowed to read, even when run with `sudo` and with *Full Disk Access*
granted to *Terminal*. Paths protected by System Integrity Protection are
one example. It is most likely on the user data volume.

mtree has no option for carrying on after such an error. (The FreeBSD
mtree(8) manual page lists none; check `man mtree` on your system.)
The only remedy is to list the offending paths in the exclude file given
with `-X`. Finding them one at a time, by running mtree until it fails,
adding the path it complained about, and running it again, can take a
very long time on a large volume.

`mtree-exclude-disallowed-files` finds them all in a single pass.
Use it when:

- an mtree run ends early with a permission error (or any other read error),
  or
- you are about to make a report of a volume you have not run mtree over
  before, and want to avoid failed runs.

#### What it does

It walks the directory given with `-p` and:

- never crosses a file-system boundary, like `mtree -x`;
- skips every path matched by the exclude file given with `-X`, and does
  not descend into excluded directories;
- reads one byte from every regular file (symbolic links, FIFOs, sockets
  and devices are neither followed nor opened);
- appends the path of anything it fails to read, or to list if it is a
  directory, to the exclude file;
- notes the directories that are firmlinks (see "Firmlinks on the Data
  volume" above). It lists them but does not exclude them.

Every kind of read error is recorded in the exclude file, except `ENOENT`
("No such file or directory"). A path that the directory listing just
showed but that then cannot be found is unusual, so it is only reported
and left out of the exclude file.

#### How to use it

Build the tools:

```zsh
cargo build --release
```

The program is then at `target/release/mtree-exclude-disallowed-files`.

The exclude file you give with `-X` is **appended to**. Work on a copy so
that the sample file in the repository stays as it is:

```zsh
cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt \
   my_excl_Macintosh_HD_Data.txt
```

Run the program with the same privileges as you would run mtree with, and
over the same path:

```zsh
sudo target/release/mtree-exclude-disallowed-files \
  -p /System/Volumes/Data/ \
  -X my_excl_Macintosh_HD_Data.txt
```

(Build first and then run the binary with `sudo`, rather than using
`sudo cargo run`, so that `cargo` does not leave root-owned files in
`target/`.)

It reads a byte from every file on the volume, so expect it to take a
while. Each path it adds is printed as it is found, and the exclude file
is updated straight away, so an interrupted run loses nothing.

```text
excluded: ./path/to/unreadable-file (open/read file: Operation not permitted (os error 1))
excluded: ./path/to/unlistable-dir (list directory: Permission denied (os error 13))
done: 1234567 files read, 98765 dirs, 2 newly excluded, 5 already excluded, 1 mount points skipped, 0 reported only (ENOENT), 0 not recordable, 0 firmlinks
```

Then run mtree as before, using the extended exclude file:

```zsh
sudo mtree \
  -c \
  -x \
  -X my_excl_Macintosh_HD_Data.txt \
  -K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type \
  -p /System/Volumes/Data/ \
  > mtree_out/macintosh_hd_data.txt
```

Run `mtree-exclude-disallowed-files -h` for a summary of the options.

#### Notes

- Use the same `-p` path for the program and for mtree. The program writes
  paths relative to `-p`, in the `./some/path` form that mtree matches
  against.
- The program can be run again at any time. It honours what is already in
  the exclude file, so a second run over an unchanged tree adds nothing.
- Existing lines in the exclude file are never changed, and no comment
  lines are ever added. Only new lines are appended.
- The exclude file holds `fnmatch(3)` patterns, as described in mtree(8).
  A pattern that contains a `/` is matched against the whole path relative
  to the start directory. Otherwise it is matched against the file name
  only. The program loads and honours such patterns, and escapes `*`, `?`,
  `[` and `\` in the paths it adds, so each added line matches exactly one
  path.
- A path whose name contains a newline cannot be written to a line-based
  file. It is reported as `NOT RECORDED` and you would have to deal with it
  separately.
- The exit status is 0 when the walk completes. It is 1 if the walk had to
  be abandoned, which happens when the `-p` directory itself cannot be
  listed or the exclude file cannot be written. It is 2 for bad arguments.
- Reading a file may cause macOS to download it first if its contents are
  stored only in iCloud. Take that into account if you have such files
  under the path you are scanning.
- The program checks that files and directories can be read, which is
  what stops mtree in the cases described above. It cannot promise that
  mtree will run through, because mtree may also fail for other reasons,
  for instance when files change while it runs. If mtree still stops
  on a path that cannot be blamed on permissions, see `mtree-bisect` below.
  Otherwise add the path it names to your exclude file by hand and run it
  again.

### When mtree fails depending on what else it walks: `mtree-bisect`

#### When to use it

Some mtree failures are not caused by an unreadable path, so
`mtree-exclude-disallowed-files` cannot fix them. For example, mtree
may stop with

```text
mtree: sw: No such file or directory
```

although `sw` exists, can be listed, and walks fine when mtree is pointed at
it alone. The error appears only when some *other* part of the tree is walked
as well. Something in that other part changes how mtree treats `sw`, and
you do not know what.

Finding it by hand means excluding half of the top-level directories, running
mtree, and repeating, and every full run can take an hour. `mtree-bisect`
does that search for you: it runs the real mtree over smaller and smaller
parts of the tree and reports the smallest set of paths that still makes
mtree fail.

#### What it does

1. **Scan.** It reads one byte from every regular file under `-p`, never
   crossing file systems, just like `mtree-exclude-disallowed-files`. Every
   path that fails, except for `ENOENT`, is added to a *working copy* of your
   exclude file in the work directory, so that protected paths such as
   `SystemKey` cannot cause failures in later rounds. Your own exclude file
   is never modified. `ENOENT` errors are only reported, in
   `scan-report.txt`.
2. **Baseline.** It runs your mtree command with nothing excluded (beyond
   the exclude file). This run must fail, otherwise there is nothing to
   bisect.
3. **Reduce.** It narrows the top-level entries down to a minimal set that
   still fails, together with the entries you give with `-k`. It uses
   delta debugging (ddmin), so it also finds failures that need several
   entries *together*.
4. **Refine.** It repeats the reduction inside each remaining directory,
   and so on downwards, until only files remain (or directories that fail
   even when empty).

#### How to use it

Build the tools with `cargo build --release`, then run the program with the
same privileges as you run mtree with. Give it the mtree command line you
normally use after `--`, but without `-p` and `-X`, which `mtree-bisect`
adds itself for every round:

```zsh
sudo target/release/mtree-bisect \
  -p /System/Volumes/Data/ \
  -X my_excl_Macintosh_HD_Data.txt \
  -w bisect_work \
  -k ./sw \
  -- mtree \
       -c \
       -x \
       -K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type
```

- `-p root` is the tree to walk.
- `-X file` is your existing exclude file, for example the extended copy
  made with `mtree-exclude-disallowed-files`. It is never modified.
- `-w dir` is the work directory, created if needed. It holds all state.
- `-k entry` is a top-level entry that stays in every round, here the
  directory that mtree complained about. It may be given several times, and
  may be written `sw` or `./sw`. Only top-level entries are accepted.
- `-m text` (optional) counts a round as failing only if its stderr contains
  `text`. Use it if different failures can occur and you only care about one,
  for example `-m 'sw:'`.
- Everything after `--` is the mtree command. Its standard output is
  discarded.

Run `sudo` on `mtree-bisect` itself, and do not put `sudo` in the command
after `--`.

Use the same keywords for the mtree command as in the run that fails. If the
failure does not depend on the checksums, a cheaper set of keywords makes
every round much faster.

A round counts as failing if the command exits with a non-zero status or
writes anything at all to stderr. If a failing round prints a different
first error line than the baseline run did, `mtree-bisect` prints a `NOTE`,
which means you may be chasing a second, unrelated problem.

Progress goes to stderr, with the time since the start in brackets, for
example (paths illustrative):

```text
[0:12:31] round 7 running  top: ./dir1 ./dir2 ./sw
[1:07:40] round 7 -> FAIL after 0:55:09: mtree: sw: No such file or directory
[1:07:40] cached FAIL  top: ./dir1 ./dir2 ./sw
```

The result is printed to stdout at the end, for example:

```text
==== result ====
kept in every round: ./sw
needed together with the kept entries:
  ./dir1/sub/file1
  ./dir2/file2
failure: mtree: sw: No such file or directory
exclude file reproducing it: bisect_work/minimal.exclude
rounds: 26 run, 16 answered from earlier results, 5:42:10 elapsed
```

Every path in the list is needed as far as the search could tell: with any
one of them excluded, the failure went away. A listed *directory* means that mtree fails even when that
directory is empty (or is a mount point, or cannot be listed).

The final selection is run once more as a check. If it does not fail the
second time, a warning says the failure may be flaky.

#### Using the result

`bisect_work/minimal.exclude` is a complete exclude file that excludes
everything except the kept entries and the paths in the result. Running
mtree with it reproduces the failure after walking only that small part of
the tree, which makes it a fast way to experiment, to look at the problem
with `fs_usage`, or to report it:

```zsh
sudo mtree -c -x -X bisect_work/minimal.exclude -p /System/Volumes/Data/ > /dev/null
```

#### Resuming

Every finished round is appended to `bisect_work/results.tsv`, and the search
is deterministic. If the program is interrupted, or you stop it, run exactly
the same command again: finished rounds are answered from `results.tsv`
without running mtree, and the search carries on where it stopped (a round
that was interrupted is simply run again). The scan is not repeated either;
delete `bisect_work/scan.done` to make it run again.

Results are matched on the tree root, the command line, `-m`, and the
exact list of paths excluded, so changing any of those makes earlier results
unusable and rounds are run afresh.

#### The work directory

| File | Contents |
| --- | --- |
| `base-exclude.txt` | working copy of your exclude file, extended by the scan |
| `scan.done` | marker that the scan completed |
| `scan-report.txt` | every error the scan met, including the `ENOENT` ones |
| `results.tsv` | one line per round: key, `FAIL` or `pass`, seconds, first line of stderr |
| `round-NNNN.exclude` | the exclude file that round used |
| `round-NNNN.stderr` | everything the command wrote to stderr in that round |
| `minimal.exclude` | exclude file that reproduces the failure with the fewest paths |

#### Notes

- You do not need to run `mtree-exclude-disallowed-files` first, because
  `mtree-bisect` does the same scan itself. But it records the paths it finds
  only in `base-exclude.txt`. If you want them added to your own exclude file
  as well, run `mtree-exclude-disallowed-files` too.
- The first rounds, which walk large parts of the tree, are the slowest.
  Expect on the order of a dozen rounds or more, and more again when the
  search has to go down into directories.
- The search needs the failure to be repeatable. A failure that comes and
  goes, or a volume that changes a lot while the search runs, can lead it
  to the wrong place. Pick a quiet moment for the run.
- If the baseline run does not fail, `mtree-bisect` stops with an error
  and nothing is bisected. Look at `round-*.stderr` in the work directory
  to see what the run printed. Make sure the command after `--` is the
  one that fails for you.
- `-k` must name a top-level entry that exists under `-p` and that is not
  excluded by your exclude file.
- Directories that are mount points are not descended into, as with
  `mtree -x`.
- If a path in the result is a firmlink, or lies inside one, it is marked
  as such, with a pointer to "Firmlinks on the Data volume". In that case
  the failure comes from how mtree behaves after leaving a firmlink, not from
  the contents of the path.
- The exit status is 0 when the search finishes, 1 on an error (including a
  baseline that does not fail), and 2 for bad arguments. Run
  `mtree-bisect -h` for a summary of the options.

## Loading mtree reports into DuckDB databases using `duckdb-mtree`

The command is `duckdb-mtree import <report|-> <out.duckdb> [parquet-stage-path]`.
The word `import` is optional, so the shorter form used below works too.

For the 'Macintosh HD' mtree report:

```zsh
duckdb-mtree \
  mtree_out/macintosh_hd.txt \
  mtree_duckdb/macintosh_hd.duckdb
```

For the 'Macintosh HD - Data' mtree report:

```zsh
duckdb-mtree \
  mtree_out/macintosh_hd_data.txt \
  mtree_duckdb/macintosh_hd_data.duckdb
```

### Probing how mtree behaves

Two scripts in `scripts/` test what the tools assume about Apple's mtree. Both
need `cargo build --release` first and are run from the repository root.

- `scripts/probe-escapes.sh` makes a directory with names that contain glob
  characters (`? * [ ] \`), spaces, an apostrophe and non-ASCII letters, and
  checks that `?` is written as `\077`, that import followed by export gives the
  same text, and that the exclude lines `mtree-exclude-disallowed-files` appends
  for unreadable files with such names really keep mtree away from them. Run it
  as an ordinary user; it needs no sudo and takes seconds.
- `scripts/probe-system-volume.sh` makes a report of the system volume
  (`mtree -p /`) the way that avoids the data volume, and tests it. It shows
  the macOS version, where `..` leads from the firmlinks and their device
  numbers, builds an exclude file that leaves out the data volume and the
  firmlinks of `/usr/share/firmlinks`, scans `/` to find what mtree cannot
  read, and makes the report with that. In a database made from the report it
  looks for the data volume, paths that occur twice and directories that share
  an inode (`scripts/system-volume-checks.sql`), compares the top-level names
  with `ls -A /`, and runs `duckdb-mtree check`. `REPORT=<file>` tests a report
  you already have; `EXCLUDE_DATA=0` leaves the data volume in, to see what
  that does. Making the report takes a long time. It needs the `duckdb`
  command.

Both print one line per check, `ok` or `FAIL`, and end with the number of
failures.

### Keywords and the database

Every keyword in a report needs a column in the table `mtree_entries`. A
keyword without one makes the import fail, so that nothing is dropped without
notice. The target of a symbolic link, `link=`, is stored decoded in the
column `link`.

The table gained that column after the first versions. A database made by an
earlier version has no `link` column, and `export` fails on it with a message
about that column. Import the report again to get a new database.

### Paths

The column `path` holds the path of each entry from the root of the report,
for example `./System/Volumes/Data`.

The path is built from the directories opened so far, and each `..` closes
one. mtree does not always close a directory it has opened: it prints a
directory it recognises as a loop without a `..`. In a report of the macOS
data volume that happens at `System/Volumes/Data`, which is the volume's own
root. mtree also writes the real path of each directory in a `# ./a/b`
comment, before the directory and again before its `..`. When such a comment
names a directory that is open, with more open on top of it, what is on top is
dropped. A comment that does not fit is ignored.

Without that, every entry after the loop would get a path one level too deep,
for example `./System/Users` for `./Users`. The export takes the names off the
paths in the same way, so the text it writes is the same either way.

## Exporting a DuckDB database back to an mtree report

```zsh
duckdb-mtree export mtree_duckdb/macintosh_hd.duckdb > macintosh_hd_roundtrip.txt
```

or, to write to a file instead of stdout:

```zsh
duckdb-mtree export mtree_duckdb/macintosh_hd.duckdb macintosh_hd_roundtrip.txt
```

The database does not store the text of entry lines, so they are regenerated:
keywords that match the `/set` defaults in effect are left out, names are
vis(3)-encoded, and lines are padded and wrapped the way mtree does it. The
keywords come in the order mtree writes them: `type`, `uid`, `gname`, `gid`,
`mode`, `nlink`, `size`, `time`, `cksum` or `link`, `md5digest`, `sha1digest`,
`ripemd160digest`, `flags`, `btime`, `atime`, `ctime`, `ptime`,
`xattrsdigest`, `inode` and `acldigest`. This is the order found in 228,665
entries of a macOS Catalina data volume, made with the options shown above,
where no two keywords came in both orders. (It is not the order of the `/set`
line, which has `flags`, `xattrsdigest` and `acldigest` right after `nlink`.)
Comments, blank lines, `/set` and `/unset` lines are stored verbatim.

For reports written by the macOS mtree with the options shown above, the
exported text is byte-for-byte identical to the original; `cargo test` checks
this for the sample reports. A report from another mtree implementation, or
one edited by hand, exports as equivalent text that may be laid out
differently.

## Run on sample data

Sample mtree reports are provided in directory `testdata/mtree_out/`.

You can do a test run on those for experimentation. For example,
using the mtree report `testdata/mtree_out/a.txt`:

```zsh
cargo run --release -- \
  testdata/mtree_out/a.txt \
  testdata/mtree_duckdb/a.duckdb \
  testdata/mtree_duckdb/a_staged.parquet
```

Expected stdout terminal output:

```text
loaded 17 entries, 21 non-entry lines
```

This will create the DuckDB database file
`testdata/mtree_duckdb/a.duckdb`.

To write the report back out of that database:

```zsh
cargo run --release -- export testdata/mtree_duckdb/a.duckdb
```

Note that by design, `duckdb-mtree` does not let you append/update
a DuckDB database file that already contains imported mtree data.
Either delete the previous file first before running again, or use
some naming scheme of your own choosing that picks unique output
files each run.

An error message will be printed if you attempt to append/update
a DuckDB database file containing the table we import mtree data into:

```text
Error: Catalog Error: Table with name "mtree_entries" already exists!

Caused by:
    Error code 1: Unknown error code
```

## Tests

```zsh
cargo test --release
```

The roundtrip tests in `src/tests/` load each of `testdata/mtree_out/a.txt`,
`b.txt`, `b_surfer.txt` and `loop_and_links.txt` into
`testdata/mtree_duckdb/<name>.duckdb` (staged
through `<name>_staged.parquet`), export that database again, and require the
result to equal the original report exactly. They replace any database and
Parquet files already in `testdata/mtree_duckdb/`.

`data_main_segment.txt` and `data_segment_root.txt` are whole reports made by
`mtree-segments` on a macOS Catalina data volume (the main segment, and the
firmlink `System/Library/PreinstalledAssets`). They have `xattrsdigest`,
`acldigest`, `cksum`, the digests and `flags` in their entries, and
`src/tests/paths.rs` checks that they render back to themselves.

The tests of `mtree-segments` (`src/tests/segments.rs`) need no database and
no firmlinks. They use directories that stand in for firmlinks and a shell
script that stands in for mtree.

`loop_and_links.txt` is an excerpt, copied line for line, of a report of a
macOS Catalina data volume. It has symbolic links and a directory that mtree
printed without a closing `..`. `src/tests/paths.rs` tests it, and a few other
things, without a database.

## Read-only system volume and user data volume on macOS

Here are a couple of commands that show a bit more what I was referring
to earlier when I referenced "read-only system volume" and "user data volume"
on macOS.

The commands were executed on an *Apple MacBook Pro (13-inch, Mid 2012)*
running macOS Catalina version 10.15.8.

```zsh
diskutil list
```

```text
/dev/disk0 (internal, physical):
   #:                       TYPE NAME                    SIZE       IDENTIFIER
   0:      GUID_partition_scheme                        *500.1 GB   disk0
   1:                        EFI EFI                     209.7 MB   disk0s1
   2:                 Apple_APFS Container disk1         499.9 GB   disk0s2

/dev/disk1 (synthesized):
   #:                       TYPE NAME                    SIZE       IDENTIFIER
   0:      APFS Container Scheme -                      +499.9 GB   disk1
                                 Physical Store disk0s2
   1:                APFS Volume Macintosh HD - Data     15.1 GB    disk1s1
   2:                APFS Volume Preboot                 25.4 MB    disk1s2
   3:                APFS Volume Recovery                526.7 MB   disk1s3
   4:                APFS Volume VM                      8.6 GB     disk1s4
   5:                APFS Volume Macintosh HD            11.2 GB    disk1s5
```

```zsh
df /
```

```text
/dev/disk1s5  976363488 21958120 906777656     3%  488417 4881329023    0%   /
```

```zsh
df /System/Volumes/
```

```text
Filesystem   512-blocks     Used Available Capacity iused      ifree %iused  Mounted on
/dev/disk1s5  976363488 21958120 906777656     3%  488417 4881329023    0%   /
```

```zsh
df /System/Volumes/Data/
```

```text
Filesystem   512-blocks     Used Available Capacity iused      ifree %iused  Mounted on
/dev/disk1s1  976363488 29457320 906774968     4%  225336 4881592104    0%   /System/Volumes/Data
```

```zsh
df -h
```

```text
Filesystem      Size   Used  Avail Capacity iused      ifree %iused  Mounted on
/dev/disk1s5   466Gi   10Gi  432Gi     3%  488417 4881329023    0%   /
devfs          194Ki  194Ki    0Bi   100%     680          0  100%   /dev
/dev/disk1s1   466Gi   14Gi  432Gi     4%  225337 4881592103    0%   /System/Volumes/Data
/dev/disk1s4   466Gi  8.0Gi  432Gi     2%       2 4881817438    0%   /private/var/vm
map auto_home    0Bi    0Bi    0Bi   100%       0          0  100%   /System/Volumes/Data/home
```

```zsh
mount
```

```text
/dev/disk1s5 on / (apfs, local, read-only, journaled)
devfs on /dev (devfs, local, nobrowse)
/dev/disk1s1 on /System/Volumes/Data (apfs, local, journaled, nobrowse)
/dev/disk1s4 on /private/var/vm (apfs, local, journaled, nobrowse)
map auto_home on /System/Volumes/Data/home (autofs, automounted, nobrowse)
```
