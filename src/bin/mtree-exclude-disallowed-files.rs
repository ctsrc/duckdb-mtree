//! mtree-exclude-disallowed-files
//!
//! Walks a directory tree (never crossing file-system boundaries), reads one
//! byte from every regular file, and appends the relative path of anything that
//! fails with "permission denied" to an mtree(8) `-X` exclude file, so that a
//! later `mtree -X <file> -p <path> ...` run does not trip over those paths.
//!
//! Usage: mtree-exclude-disallowed-files -p <path> -X <exclude-file>

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: mtree-exclude-disallowed-files -p <path> -X <exclude-file>

  -p path          directory to walk (never crosses a mount point)
  -X exclude-file  mtree(8) exclude file: loaded, honoured, and appended to
  -h               show this help";

// ---------------------------------------------------------------------------
// fnmatch(3)-style matching on raw bytes (mtree -X files hold fnmatch patterns)
// Supports * ? [...] (with ! or ^ negation and ranges) and backslash escapes.
// Wildcards never match '/', like FNM_PATHNAME.
// ---------------------------------------------------------------------------

/// Parse a bracket expression starting at `pat[p] == b'['`.
/// Returns (does `c` match, index just past the closing ']'), or None if the
/// bracket expression is unterminated.
fn match_bracket(pat: &[u8], p: usize, c: u8) -> Option<(bool, usize)> {
    let mut k = p + 1;
    let negate = k < pat.len() && (pat[k] == b'!' || pat[k] == b'^');
    if negate {
        k += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        if k >= pat.len() {
            return None;
        }
        let mut lo = pat[k];
        if lo == b']' && !first {
            return Some((matched != negate, k + 1));
        }
        first = false;
        if lo == b'\\' && k + 1 < pat.len() {
            k += 1;
            lo = pat[k];
        }
        k += 1;
        if k + 1 < pat.len() && pat[k] == b'-' && pat[k + 1] != b']' {
            let mut hi = pat[k + 1];
            k += 2;
            if hi == b'\\' && k < pat.len() {
                hi = pat[k];
                k += 1;
            }
            if lo <= c && c <= hi {
                matched = true;
            }
        } else if lo == c {
            matched = true;
        }
    }
}

/// Match one non-`*` pattern element at `pat[p]` against byte `c`.
/// Returns the pattern index after the element on success.
fn match_one(pat: &[u8], p: usize, c: u8) -> Option<usize> {
    if p >= pat.len() {
        return None;
    }
    match pat[p] {
        b'?' => (c != b'/').then_some(p + 1),
        b'\\' if p + 1 < pat.len() => (pat[p + 1] == c).then_some(p + 2),
        b'[' => match match_bracket(pat, p, c) {
            Some((m, np)) => (m && c != b'/').then_some(np),
            None => (c == b'[').then_some(p + 1), // unterminated: literal '['
        },
        lit => (lit == c).then_some(p + 1),
    }
}

fn fnmatch(pat: &[u8], s: &[u8]) -> bool {
    let (mut p, mut i) = (0usize, 0usize);
    // (pattern index after the last '*', next string index that '*' may eat)
    let mut star: Option<(usize, usize)> = None;
    while i < s.len() || p < pat.len() {
        if p < pat.len() && pat[p] == b'*' {
            while p < pat.len() && pat[p] == b'*' {
                p += 1;
            }
            star = Some((p, i));
            continue;
        }
        if i < s.len()
            && let Some(np) = match_one(pat, p, s[i])
        {
            p = np;
            i += 1;
            continue;
        }
        match star {
            Some((sp, si)) if si < s.len() && s[si] != b'/' => {
                star = Some((sp, si + 1));
                p = sp;
                i = si + 1;
            }
            _ => return false,
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Exclude file
// ---------------------------------------------------------------------------

struct ExcludeFile {
    path: PathBuf,
    patterns: Vec<Vec<u8>>,
    needs_newline: bool,
    out: Option<File>,
}

impl ExcludeFile {
    fn load(path: &Path) -> io::Result<Self> {
        let data = fs::read(path)?;
        let needs_newline = data.last().is_some_and(|&b| b != b'\n');
        let patterns = data
            .split(|&b| b == b'\n')
            .filter(|l| !l.is_empty() && l[0] != b'#') // blank lines and comments
            .map(|l| l.to_vec())
            .collect();
        Ok(Self {
            path: path.to_path_buf(),
            patterns,
            needs_newline,
            out: None,
        })
    }

    /// Same rule as mtree(8) -X: a pattern containing '/' is matched against the
    /// whole path (relative to the start directory, written "./..."); otherwise
    /// against the basename only.
    fn is_excluded(&self, rel: &[u8], name: &[u8]) -> bool {
        self.patterns.iter().any(|pat| {
            if pat.contains(&b'/') {
                fnmatch(pat, rel)
            } else {
                fnmatch(pat, name)
            }
        })
    }

    /// Append one path as a literal pattern, flushed immediately so progress is
    /// kept even if this program is interrupted.
    fn append(&mut self, rel: &[u8]) -> io::Result<()> {
        if self.out.is_none() {
            self.out = Some(OpenOptions::new().append(true).open(&self.path)?);
        }
        let mut line = Vec::with_capacity(rel.len() + 2);
        if self.needs_newline {
            line.push(b'\n');
        }
        for &b in rel {
            // Escape fnmatch metacharacters so the entry matches only this path.
            if matches!(b, b'*' | b'?' | b'[' | b'\\') {
                line.push(b'\\');
            }
            line.push(b);
        }
        line.push(b'\n');
        self.out.as_mut().unwrap().write_all(&line)?;
        self.needs_newline = false;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Walker
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Stats {
    files_read: u64,
    dirs_visited: u64,
    skipped_excluded: u64,
    skipped_other_fs: u64,
    newly_excluded: u64,
    other_errors: u64,
}

struct Walker {
    root_dev: u64,
    exclude: ExcludeFile,
    stats: Stats,
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

impl Walker {
    /// Permission denied -> record in the exclude file. Anything else -> warn.
    /// Only an inability to write the exclude file is fatal.
    fn handle_error(&mut self, rel: &[u8], what: &str, err: io::Error) -> io::Result<()> {
        // Rust maps both EACCES and EPERM ("Operation not permitted", which is
        // what macOS returns for SIP/TCC-protected paths) to PermissionDenied.
        if err.kind() == io::ErrorKind::PermissionDenied {
            if rel.contains(&b'\n') {
                eprintln!(
                    "warning: cannot record {what} {:?}: name contains a newline",
                    lossy(rel)
                );
                self.stats.other_errors += 1;
            } else {
                self.exclude.append(rel)?;
                self.stats.newly_excluded += 1;
                eprintln!("excluded: {} ({what}: {err})", lossy(rel));
            }
        } else {
            eprintln!("warning: {what} {}: {err}", lossy(rel));
            self.stats.other_errors += 1;
        }
        Ok(())
    }

    fn run(&mut self, root: &Path) -> io::Result<()> {
        // (absolute path, path relative to root in "./a/b" form)
        let mut stack: Vec<(PathBuf, Vec<u8>)> = vec![(root.to_path_buf(), b".".to_vec())];

        while let Some((dir, rel_dir)) = stack.pop() {
            let rd = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) if rel_dir == b"." => return Err(e), // cannot even list the root
                Err(e) => {
                    self.handle_error(&rel_dir, "directory", e)?;
                    continue;
                }
            };
            self.stats.dirs_visited += 1;

            for entry in rd {
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) => {
                        self.handle_error(&rel_dir, "directory entry in", e)?;
                        continue;
                    }
                };
                let name = entry.file_name();
                let name_b = name.as_bytes();
                let mut rel = Vec::with_capacity(rel_dir.len() + 1 + name_b.len());
                rel.extend_from_slice(&rel_dir);
                rel.push(b'/');
                rel.extend_from_slice(name_b);

                if self.exclude.is_excluded(&rel, name_b) {
                    self.stats.skipped_excluded += 1;
                    continue;
                }

                let ft = match entry.file_type() {
                    Ok(ft) => ft,
                    Err(e) => {
                        self.handle_error(&rel, "stat", e)?;
                        continue;
                    }
                };
                let path = entry.path();

                if ft.is_dir() {
                    // Never cross a file-system boundary: a directory on a
                    // different device is a mount point; don't descend.
                    match fs::symlink_metadata(&path) {
                        Ok(md) if md.dev() == self.root_dev => stack.push((path, rel)),
                        Ok(_) => self.stats.skipped_other_fs += 1,
                        Err(e) => self.handle_error(&rel, "stat", e)?,
                    }
                } else if ft.is_file() {
                    match read_one_byte(&path) {
                        Ok(()) => self.stats.files_read += 1,
                        Err(e) => self.handle_error(&rel, "file", e)?,
                    }
                }
                // symlinks, fifos, sockets, devices: not followed, not opened
            }
        }
        Ok(())
    }
}

fn read_one_byte(path: &Path) -> io::Result<()> {
    let mut f = File::open(path)?;
    let mut b = [0u8; 1];
    loop {
        match f.read(&mut b) {
            Ok(_) => return Ok(()), // 0 bytes just means an empty file
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

// ---------------------------------------------------------------------------

fn parse_args() -> Result<(PathBuf, PathBuf), String> {
    let (mut root, mut excl) = (None, None);
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        match a.to_str() {
            Some("-p") => root = Some(PathBuf::from(it.next().ok_or("-p needs an argument")?)),
            Some("-X") => excl = Some(PathBuf::from(it.next().ok_or("-X needs an argument")?)),
            Some("-h") | Some("--help") => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            _ => return Err(format!("unknown argument {a:?}")),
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
            eprintln!("mtree-exclude-disallowed-files: {m}\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let exclude = match ExcludeFile::load(&excl_path) {
        Ok(e) => e,
        Err(e) => {
            eprintln!(
                "mtree-exclude-disallowed-files: cannot read exclude file {}: {e}",
                excl_path.display()
            );
            return ExitCode::from(1);
        }
    };
    let root_dev = match fs::metadata(&root) {
        Ok(md) => md.dev(),
        Err(e) => {
            eprintln!(
                "mtree-exclude-disallowed-files: cannot stat {}: {e}",
                root.display()
            );
            return ExitCode::from(1);
        }
    };

    let mut w = Walker {
        root_dev,
        exclude,
        stats: Stats::default(),
    };
    let result = w.run(&root);
    let s = &w.stats;
    eprintln!(
        "done: {} files read, {} dirs, {} newly excluded, {} already excluded, \
         {} mount points skipped, {} other errors",
        s.files_read,
        s.dirs_visited,
        s.newly_excluded,
        s.skipped_excluded,
        s.skipped_other_fs,
        s.other_errors
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mtree-exclude-disallowed-files: aborted: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fnmatch;

    fn m(p: &str, s: &str) -> bool {
        fnmatch(p.as_bytes(), s.as_bytes())
    }

    #[test]
    fn literal_paths_from_the_exclude_file() {
        assert!(m("./.Spotlight-V100", "./.Spotlight-V100"));
        assert!(m(
            "./private/var/db/SystemKey",
            "./private/var/db/SystemKey"
        ));
        assert!(!m("./.Spotlight-V100", "./.Spotlight-V100/Store"));
        assert!(!m("./.fseventsd", "./a/.fseventsd"));
    }

    #[test]
    fn wildcards() {
        assert!(m("*.log", "a.log"));
        assert!(m("*", ""));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "a/c"));
        assert!(!m("./*", "./a/b")); // '*' does not cross '/'
        assert!(m("./*/b", "./a/b"));
    }

    #[test]
    fn brackets_and_escapes() {
        assert!(m("[abc]x", "bx"));
        assert!(m("[a-c]x", "bx"));
        assert!(!m("[!a-c]x", "bx"));
        assert!(m("[^a-c]x", "zx"));
        assert!(m("a\\*b", "a*b"));
        assert!(!m("a\\*b", "aXb"));
        assert!(m("a\\[b", "a[b"));
        assert!(m("a\\\\b", "a\\b"));
        assert!(m("[", "[")); // unterminated bracket is literal
    }
}
