//! mtree-exclude-disallowed-files
//!
//! Walks a directory tree (never crossing file-system boundaries), reads one
//! byte from every regular file, and appends the relative path of anything that
//! fails to read to an mtree(8) `-X` exclude file, so that a later
//! `mtree -X <file> -p <path> ...` run does not trip over those paths.
//!
//! Every error except ENOENT is recorded in the exclude file. ENOENT (a path
//! that was listed but then "does not exist") is only reported.
//!
//! Usage: mtree-exclude-disallowed-files -p <path> -X <exclude-file>

// NOTE: `duckdb_mtree` is the library crate name; change it if yours differs.
use duckdb_mtree::disallowed::{ExcludeFile, Scanner};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

const NAME: &str = "mtree-exclude-disallowed-files";

const USAGE: &str = "usage: mtree-exclude-disallowed-files -p <path> -X <exclude-file>

  -p path          directory to walk (never crosses a mount point)
  -X exclude-file  mtree(8) exclude file: loaded, honoured, and appended to
  -h               show this help

Every read error except ENOENT adds the path to the exclude file.";

fn parse_args() -> Result<(PathBuf, PathBuf), String> {
    let (mut root, mut excl) = (None, None);
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        match a.to_str() {
            Some("-p") => root = Some(PathBuf::from(it.next().ok_or("-p needs an argument")?)),
            Some("-X") => excl = Some(PathBuf::from(it.next().ok_or("-X needs an argument")?)),
            Some("-h" | "--help") => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            _ => return Err(format!("unknown argument {}", a.display())),
        }
    }
    match (root, excl) {
        (Some(r), Some(x)) => Ok((r, x)),
        _ => Err("both -p and -X are required".into()),
    }
}

fn main() -> ExitCode {
    let (root, excl_path) = match parse_args() {
        Ok(v) => v,
        Err(m) => {
            eprintln!("{NAME}: {m}\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let exclude = match ExcludeFile::load(&excl_path) {
        Ok(e) => e,
        Err(e) => {
            eprintln!(
                "{NAME}: cannot read exclude file {}: {e}",
                excl_path.display()
            );
            return ExitCode::from(1);
        }
    };
    if let Err(e) = fs::metadata(&root) {
        eprintln!("{NAME}: cannot stat {}: {e}", root.display());
        return ExitCode::from(1);
    }
    let mut scanner = match Scanner::new(&root, exclude) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{NAME}: {e}");
            return ExitCode::from(1);
        }
    };

    let result = scanner.scan(&mut |issue| eprintln!("{issue}"));
    eprintln!("done: {}", scanner.stats);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{NAME}: aborted: {e}");
            ExitCode::from(1)
        }
    }
}
