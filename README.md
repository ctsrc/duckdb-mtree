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

The provided sample exclude file tells mtree to ignore
some special files and directories found on the read-only
system volume in macOS Catalina.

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
  directory, to the exclude file.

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
done: 1234567 files read, 98765 dirs, 2 newly excluded, 5 already excluded, 1 mount points skipped, 0 reported only (ENOENT), 0 not recordable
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
  for instance when files change while it runs. If mtree still stops,
  add the path it names to your exclude file by hand and run it again.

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
vis(3)-encoded, and lines are padded and wrapped the way mtree does it.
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
`b.txt` and `b_surfer.txt` into `testdata/mtree_duckdb/<name>.duckdb` (staged
through `<name>_staged.parquet`), export that database again, and require the
result to equal the original report exactly. They replace any database and
Parquet files already in `testdata/mtree_duckdb/`.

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