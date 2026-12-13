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
use duckdb_mtree::disallowed::{ExcludeFile, Scanner, lossy};
use duckdb_mtree::firmlinks::{
    DATA_VOLUME_ROOT, SYSTEM_FIRMLINKS_FILE, load_firmlinks_file, reconcile,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const NAME: &str = "mtree-exclude-disallowed-files";

const USAGE: &str = "usage: mtree-exclude-disallowed-files -p <path> -X <exclude-file>

  -p path          directory to walk (never crosses a mount point)
  -X exclude-file  mtree(8) exclude file: loaded, honoured, and appended to
  -h               show this help

Every read error except ENOENT adds the path to the exclude file.

Directories where \"..\" does not lead back to the parent (firmlinks on macOS)
are listed but not excluded.";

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

/// Say which directories are firmlinks, and for the data volume compare that
/// with the system's list.
fn report_firmlinks(root: &Path, found: &[Vec<u8>]) {
    if !found.is_empty() {
        eprintln!(
            "firmlinks: {} directories where \"..\" does not lead back to the parent:",
            found.len()
        );
        for d in found {
            eprintln!("  {}", lossy(d));
        }
        eprintln!(
            "  mtree looks names up in the wrong directory after leaving one of these,\n  \
             so a plain walk of {} can fail or describe the wrong files.\n  \
             See \"Firmlinks\" in the README.",
            root.display()
        );
    }

    // The system's list only describes the data volume.
    if fs::canonicalize(root).is_ok_and(|p| p == Path::new(DATA_VOLUME_ROOT))
        && let Ok(listed) = load_firmlinks_file(Path::new(SYSTEM_FIRMLINKS_FILE))
    {
        let r = reconcile(root, found, &listed);
        if r.is_exact() {
            eprintln!("  matches {SYSTEM_FIRMLINKS_FILE}");
        }
        for d in &r.detected_only {
            eprintln!("  found, but not in {SYSTEM_FIRMLINKS_FILE}: {}", lossy(d));
        }
        for d in &r.listed_only {
            eprintln!("  in {SYSTEM_FIRMLINKS_FILE}, but not found: {}", lossy(d));
        }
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
    report_firmlinks(&root, &scanner.firmlink_dirs);
    eprintln!("done: {}", scanner.stats);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{NAME}: aborted: {e}");
            ExitCode::from(1)
        }
    }
}
