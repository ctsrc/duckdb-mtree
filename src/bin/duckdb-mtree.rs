use anyhow::{Context, Result, bail};
use duckdb_mtree::{export, load, parse};
use std::fs::File;
use std::io::{BufWriter, Write};

const USAGE: &str = "\
usage:
  duckdb-mtree import <report.mtree|-> <out.duckdb> [parquet-stage-path]
  duckdb-mtree export <in.duckdb> [out.mtree|-]

For backwards compatibility, `import` may be left out:
  duckdb-mtree <report.mtree|-> <out.duckdb> [parquet-stage-path]

`-` means stdin for the report and stdout for the exported text, which is
also where `export` writes when no output file is given.";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("export") => run_export(&args[1..]),
        Some("import") => run_import(&args[1..]),
        _ => run_import(&args),
    }
}

fn run_import(args: &[String]) -> Result<()> {
    let (input, db, stage_path) = match args {
        [input, db] => (input, db, "mtree_staged.parquet"),
        [input, db, stage] => (input, db, stage.as_str()),
        _ => bail!("{}", USAGE),
    };

    let bytes = if input == "-" {
        let mut v = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut v)?;
        v
    } else {
        std::fs::read(input).with_context(|| format!("reading {input}"))?
    };
    let text = String::from_utf8(bytes).context("report is not valid UTF-8")?;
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
