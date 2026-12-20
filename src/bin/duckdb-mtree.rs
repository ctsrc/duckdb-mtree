//! `duckdb-mtree` loads an mtree(8) report losslessly into a DuckDB database,
//! writes it back out as an mtree report, and checks a report of the macOS data
//! volume for damage caused by firmlinks.
//!
//! ```text
//! duckdb-mtree import <report.mtree|-> <out.duckdb> [parquet-stage-path]
//! duckdb-mtree export <in.duckdb> [out.mtree|-]
//! duckdb-mtree check [--firmlinks <file>] [--assume-data] <report.mtree|->
//! ```
//!
//! `import` may be left out: `duckdb-mtree <report> <out.duckdb>` works too. A `-`
//! means stdin for the report and stdout for the exported text, which is also where
//! `export` writes when no output file is given.
//!
//! # `import`
//!
//! The report is parsed, staged through a Parquet file and loaded into two tables.
//! The Parquet file is `mtree_staged.parquet` in the current directory unless you
//! name another. It is left in place after the import; delete it if you do not
//! need it. When it is done the program prints
//! `loaded N entries, M non-entry lines`.
//!
//! An import never touches a database that already has the table `mtree_entries`;
//! it stops with `Table with name "mtree_entries" already exists!`. Delete the file
//! or pick a new name.
//!
//! ## The tables
//!
//! - `mtree_entries` has one row per entry line, with the columns `source_line`,
//!   `path`, `entry_type`, `uid`, `gid`, `gname`, `mode`, `nlink`, `size`, `flags`,
//!   `inode`, `cksum`, `mtime_ns`, `btime_ns`, `atime_ns`, `ctime_ns`, `ptime_ns`,
//!   `md5digest`, `sha1digest`, `ripemd160digest`, `xattrsdigest`, `acldigest` (the
//!   digests are `BLOB`) and `link`, the decoded target of a symbolic link.
//! - `mtree_lines` holds everything else (the header, comments, blank lines, `/set`
//!   and `/unset`) verbatim, with `source_line` and `kind`.
//!
//! ## Keywords
//!
//! Every keyword in a report needs a column in `mtree_entries`. A keyword without
//! one (for example `sha256digest`) makes the import fail, naming the line and the
//! keyword, so that nothing is dropped without notice.
//!
//! A name that decodes to something that is not valid UTF-8 also makes the import
//! fail. APFS file names are UTF-8, so this should not happen on macOS.
//!
//! ## Paths
//!
//! The column `path` holds the path of each entry from the root of the report, for
//! example `./System/Volumes/Data`.
//!
//! The path is built from the directories opened so far, and each `..` closes one.
//! mtree does not always close a directory it has opened: it prints a directory it
//! recognises as a loop without a `..`. In a report of the macOS data volume that
//! happens at `System/Volumes/Data`, which is the volume's own root. mtree also
//! writes the real path of each directory in a `# ./a/b` comment, before the
//! directory and again before its `..`. When such a comment names a directory that
//! is open, with more open on top of it, what is on top is dropped. A comment that
//! does not fit is ignored.
//!
//! Without that, every entry after the loop would get a path one level too deep,
//! for example `./System/Users` for `./Users`. The export takes the names off the
//! paths in the same way, so the text it writes is the same either way. A report
//! that stops early, with directories still open at the end, imports without
//! error.
//!
//! Each `..` line is stored as a row with no `path`, which is needed to export the
//! report again. `import` counts these rows in "loaded N entries". Use
//! `WHERE path IS NOT NULL` when you count real entries.
//!
//! A database made before the `link` column existed cannot be exported; import the
//! report again.
//!
//! # `export`
//!
//! The database does not store the text of entry lines, so they are regenerated:
//! keywords that match the `/set` defaults in effect are left out, names are
//! vis(3)-encoded, and lines are padded and wrapped the way mtree does it. The
//! keywords come in the order mtree writes them: `type`, `uid`, `gname`, `gid`,
//! `mode`, `nlink`, `size`, `time`, `cksum` or `link`, `md5digest`, `sha1digest`,
//! `ripemd160digest`, `flags`, `btime`, `atime`, `ctime`, `ptime`, `xattrsdigest`,
//! `inode` and `acldigest`. This is the order found in 228,665 entries of a macOS
//! Catalina data volume, where no two keywords came in both orders. (It is not the
//! order of the `/set` line, which has `flags`, `xattrsdigest` and `acldigest`
//! right after `nlink`.) Comments, blank lines, `/set` and `/unset` lines are
//! stored verbatim.
//!
//! For reports written by macOS mtree with the options in the README, the exported
//! text is byte-for-byte identical to the original; `cargo test` checks this for
//! the sample reports. A report from another mtree implementation, or one edited by
//! hand, exports as equivalent text that may be laid out differently.
//!
//! # `check`
//!
//! On macOS Catalina and later, directories such as `/Applications` and `/Users`
//! are firmlinks on the data volume. Stepping out of one with `..` leads to `/`,
//! not back to where it was entered, so an mtree walk that crosses one looks later
//! names up in the wrong directory, silently. `check` looks at a report for the
//! signs of that.
//!
//! ```zsh
//! duckdb-mtree check mtree_out/macintosh_hd_data.txt
//! duckdb-mtree export db.duckdb | duckdb-mtree check -      # check a database
//! ```
//!
//! `check` only reads the structure of the report, so it also reads reports that
//! `import` would refuse. Keywords for which the database has no column are
//! ignored. It reads the whole report into memory.
//!
//! ## What is examined
//!
//! - A report of the **data volume**, whose header says `tree: /System/Volumes/Data`
//!   (use `--assume-data` for a report without such a header). The list of
//!   firmlinks is read from `/usr/share/firmlinks`; for a report made on another
//!   machine, copy that file from it and name it with `--firmlinks <file>`. The
//!   program lists
//!   - the firmlink directories that appear in the report;
//!   - the first entry that follows one of them, since every entry from there on
//!     was looked up after mtree had left a firmlink;
//!   - entries found where the data volume holds nothing but firmlinks. The
//!     directories that lead to a firmlink, such as `usr` for `usr/local`, have no
//!     other contents on the data volume, so anything else found there most likely
//!     came from the system volume. A stray file placed there by hand would be
//!     listed too. The total of these entries and everything below them is given
//!     as a share of the report.
//! - A report of the **system volume**, with `tree: /`, is examined for one thing:
//!   whether mtree walked into `/System/Volumes/Data`. If there are entries below
//!   it the report is wrong; if not, it is `OK`. (On macOS 10.15.8 `-x` does not
//!   keep mtree out of the data volume, because `/` and the data volume have the
//!   same device number.)
//! - Any other report is not checked.
//!
//! ## Example (illustrative)
//!
//! ```text
//! tree:     /System/Volumes/Data
//! entries:  11
//!
//! firmlink directories in the report: 3
//!   Applications  (line 16)
//!   Library  (line 22)
//!   usr/local  (line 29)
//!
//! mtree left the firmlink Applications and went on at line 22.
//! The 7 entries from there on were looked up after that, and may have
//! been resolved in the wrong directory.
//!
//! entries where the data volume has nothing but firmlinks: 1
//!   usr/standalone  (line 33, 2 entries below)
//!   together with what is below them: 3 of 11 entries (27.2%)
//!
//! WRONG: the report contains entries that should not exist on the data volume.
//! They most likely come from the system volume.
//! ```
//!
//! ## Verdicts and exit status
//!
//! | Verdict | Meaning | Exit status |
//! |---|---|---|
//! | `OK` | no firmlink directory is followed by other entries in the report | 0 |
//! | `POSSIBLY AFFECTED` | the walk went through firmlinks; nothing shows that an entry is wrong, but that cannot be ruled out | 3 |
//! | `WRONG` | the report contains entries that should not be on the volume | 3 |
//! | `Not checked` | the report is of neither volume | 4 |
//!
//! Any other failure exits with status 1. `OK` is no proof that the report is
//! right: the check only recognises the signs described above, and the firmlink
//! list is the one of the machine it was read from.
//!
//! # See also
//!
//! `mtree-segments` makes a correct report of the data volume, so that `check` has
//! nothing to find.

use anyhow::{Context, Result, bail};
use duckdb_mtree::firmlinks::{self, Verdict};
use duckdb_mtree::{export, load, parse};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "\
usage:
  duckdb-mtree import <report.mtree|-> <out.duckdb> [parquet-stage-path]
  duckdb-mtree export <in.duckdb> [out.mtree|-]
  duckdb-mtree check [--firmlinks <file>] [--assume-data] <report.mtree|->

For backwards compatibility, `import` may be left out:
  duckdb-mtree <report.mtree|-> <out.duckdb> [parquet-stage-path]

`-` means stdin for the report and stdout for the exported text, which is
also where `export` writes when no output file is given.

`check` looks at a report of the macOS data volume for signs that mtree was
thrown off by firmlinks (see the README). The list of firmlinks is read from
/usr/share/firmlinks unless --firmlinks names another file. Only reports whose
header says they were made from /System/Volumes/Data are examined, unless
--assume-data is given. A report of the system volume, `/`, is examined for
one thing: whether mtree walked into /System/Volumes/Data, which it should not
have. To check a database, export it into the check:
  duckdb-mtree export in.duckdb | duckdb-mtree check -

Exit status of `check`: 0 nothing found, 3 the report is wrong or possibly
affected, 4 the report was of neither volume and so not checked. Any
other failure exits with status 1.";

fn main() -> Result<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        Some("export") => run_export(&args[1..]).map(|()| ExitCode::SUCCESS),
        Some("check") => run_check(&args[1..]),
        Some("import") => run_import(&args[1..]).map(|()| ExitCode::SUCCESS),
        _ => run_import(&args).map(|()| ExitCode::SUCCESS),
    }
}

/// The text of a report, from a file or from stdin when `input` is `-`.
fn read_report(input: &str) -> Result<String> {
    let bytes = if input == "-" {
        let mut v = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut v)?;
        v
    } else {
        std::fs::read(input).with_context(|| format!("reading {input}"))?
    };
    String::from_utf8(bytes).context("report is not valid UTF-8")
}

fn run_import(args: &[String]) -> Result<()> {
    let (input, db, stage_path) = match args {
        [input, db] => (input, db, "mtree_staged.parquet"),
        [input, db, stage] => (input, db, stage.as_str()),
        _ => bail!("{}", USAGE),
    };

    let text = read_report(input)?;
    let parsed = parse(&text)?;

    load(&parsed, db, stage_path)?;

    println!(
        "loaded {} entries, {} non-entry lines",
        parsed.rows.len(),
        parsed.meta.len()
    );
    Ok(())
}

fn run_export(args: &[String]) -> Result<()> {
    let (db, out) = match args {
        [db] => (db, "-"),
        [db, out] => (db, out.as_str()),
        _ => bail!("{}", USAGE),
    };

    if out == "-" {
        let stdout = std::io::stdout();
        export(db, BufWriter::new(stdout.lock()))
    } else {
        let file = File::create(out).with_context(|| format!("creating {out}"))?;
        let mut w = BufWriter::new(file);
        export(db, &mut w)?;
        w.flush().with_context(|| format!("writing {out}"))
    }
}

fn run_check(args: &[String]) -> Result<ExitCode> {
    let mut list_path = firmlinks::SYSTEM_FIRMLINKS_FILE;
    let mut assume_data = false;
    let mut input = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--firmlinks" => {
                list_path = it.next().context("--firmlinks needs a file")?;
            }
            "--assume-data" => assume_data = true,
            _ if input.is_none() => input = Some(a.as_str()),
            _ => bail!("{USAGE}"),
        }
    }
    let Some(input) = input else {
        bail!("{USAGE}");
    };

    let listed = firmlinks::load_firmlinks_file(Path::new(list_path)).with_context(|| {
        format!("the list of firmlinks is needed; use --firmlinks to name a copy of {list_path}")
    })?;
    let parsed = parse(&read_report(input)?)?;

    let report = firmlinks::check(&parsed, &listed, assume_data);
    print!("{report}");
    Ok(match report.verdict() {
        Verdict::Clean => ExitCode::SUCCESS,
        Verdict::PossiblyAffected | Verdict::Wrong => ExitCode::from(3),
        Verdict::NotApplicable => ExitCode::from(4),
    })
}
