use anyhow::{Context, Result, bail};
use duckdb_mtree::{load, parse};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        bail!("usage: duckdb-mtree <report.mtree|-> <out.duckdb> [parquet-stage-path]");
    }
    let stage_path = args
        .get(2)
        .map(String::as_str)
        .unwrap_or("mtree_staged.parquet");

    let bytes = if args[0] == "-" {
        let mut v = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut v)?;
        v
    } else {
        std::fs::read(&args[0]).with_context(|| format!("reading {}", args[0]))?
    };
    let text = String::from_utf8(bytes).context("report is not valid UTF-8")?;
    let parsed = parse(&text)?;

    load(&parsed, &args[1], stage_path)?;

    println!(
        "loaded {} entries, {} non-entry lines",
        parsed.rows.len(),
        parsed.meta.len()
    );
    Ok(())
}
