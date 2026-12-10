# `duckdb-mtree`

Load an mtree(8) report losslessly into a DuckDB database.

Developed on macOS Catalina version 10.15.8 using
Rust stable toolchain version 1.100.1
(cargo 1.100.1 (3acc79c0c 2026-11-05) + rustc 1.100.1 (20ddd0171 2026-11-25)).

You'll need the Rust toolchain to build from source –
get it from the official site at <https://rustup.rs>.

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

## Loading mtree reports into DuckDB databases using `duckdb-mtree`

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
