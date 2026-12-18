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
