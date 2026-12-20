//! `mtree-exclude-disallowed-files` finds every path that mtree cannot read and
//! appends it to an mtree(8) exclude file, in a single pass.
//!
//! ```text
//! mtree-exclude-disallowed-files -p <path> -X <exclude-file>
//! ```
//!
//! # When to use it
//!
//! Sometimes mtree stops before it has walked everything, and the report is left
//! incomplete. It prints an error such as
//!
//! ```text
//! mtree: SystemKey: Operation not permitted
//! ```
//!
//! and exits. This happens when mtree meets a file or directory that it is not
//! allowed to read, even when run with `sudo` and with *Full Disk Access* granted
//! to *Terminal*. Paths protected by System Integrity Protection are one example.
//! It is most likely on the user data volume.
//!
//! mtree has no option for carrying on after such an error, so the only remedy is
//! to list the offending paths in the exclude file given with `-X`. Finding them one
//! at a time, by running mtree until it fails, can take a very long time on a large
//! volume. This program finds them all in one pass. Use it when an mtree run ends
//! early with a permission error (or any other read error), or before you make a
//! report of a volume you have not run mtree over before.
//!
//! # What it does
//!
//! It walks the directory given with `-p` and:
//!
//! - never crosses a file-system boundary, like `mtree -x`;
//! - skips every path matched by the exclude file given with `-X`, and does not
//!   descend into excluded directories;
//! - reads one byte from every regular file (symbolic links, FIFOs, sockets and
//!   devices are neither followed nor opened);
//! - appends the path of anything it fails to read, or to list if it is a
//!   directory, to the exclude file;
//! - notes the directories that are firmlinks and lists them, but does not exclude
//!   them, because they can be read.
//!
//! Every kind of read error is recorded in the exclude file, except `ENOENT` ("No
//! such file or directory"). A path that the directory listing just showed but that
//! then cannot be found is unusual, so it is only reported and left out of the
//! exclude file.
//!
//! ## Firmlinks
//!
//! A directory is a firmlink if `..` from it does not lead to the directory that
//! contains it. This does not rely on the system's list, so it also finds firmlinks
//! nested deeper, such as `usr/local`. When the tree is `/System/Volumes/Data`, the
//! program compares what it found with `/usr/share/firmlinks` and prints the
//! differences. A directory that cannot be searched cannot be tested; the summary
//! line says how many.
//!
//! # Usage
//!
//! The exclude file you give with `-X` is **appended to**. Work on a copy so that
//! the sample file in the repository stays as it is, and use the same `-p` path for
//! this program and for mtree, because it writes paths relative to `-p`, in the
//! `./some/path` form that mtree matches against:
//!
//! ```zsh
//! cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt my_excl_Macintosh_HD_Data.txt
//! sudo target/release/mtree-exclude-disallowed-files \
//!   -p /System/Volumes/Data/ \
//!   -X my_excl_Macintosh_HD_Data.txt
//! ```
//!
//! Build first and then run the binary with `sudo`, rather than using
//! `sudo cargo run`, so that `cargo` does not leave root-owned files in `target/`.
//!
//! It reads a byte from every file on the volume, so expect it to take a while. Each
//! path it adds is printed as it is found, and the exclude file is updated straight
//! away, so an interrupted run loses nothing:
//!
//! ```text
//! excluded: ./path/to/unreadable-file (open/read file: Operation not permitted (os error 1))
//! excluded: ./path/to/unlistable-dir (list directory: Permission denied (os error 13))
//! done: 1234567 files read, 98765 dirs, 2 newly excluded, 5 already excluded, 1 mount points skipped, 0 reported only (ENOENT), 0 not recordable, 0 firmlinks
//! ```
//!
//! Then run mtree as before with the extended exclude file.
//!
//! # Notes
//!
//! - The program can be run again at any time. It honours what is already in the
//!   exclude file, so a second run over an unchanged tree adds nothing.
//! - Existing lines in the exclude file are never changed, and no comment lines are
//!   ever added. Only new lines are appended.
//! - The exclude file holds `fnmatch(3)` patterns, as described in mtree(8). A
//!   pattern that contains a `/` is matched against the whole path relative to the
//!   start directory; otherwise it is matched against the file name only. The
//!   program loads and honours such patterns, and escapes `*`, `?`, `[` and `\` in
//!   the paths it adds, so each added line matches exactly one path. Apple's mtree
//!   honours these backslash escapes (checked by `scripts/probe-escapes.sh`).
//! - A path whose name contains a newline cannot be written to a line-based file. It
//!   is reported as `NOT RECORDED` and you would have to deal with it separately.
//! - Reading a file may cause macOS to download it first if its contents are stored
//!   only in iCloud.
//! - The program checks that files and directories can be read, which is what stops
//!   mtree in the cases described above. It cannot promise that mtree will run
//!   through, because mtree may also fail for other reasons, for instance when files
//!   change while it runs. If mtree still stops on a path that cannot be blamed on
//!   permissions, see `mtree-bisect`; otherwise add the path it names to your
//!   exclude file by hand and run it again.
//!
//! # Exit status
//!
//! 0 when the walk completes. 1 if the walk had to be abandoned, which happens when
//! the `-p` directory itself cannot be listed or the exclude file cannot be written.
//! 2 for bad arguments.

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
