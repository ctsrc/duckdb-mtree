//! Shared building blocks for the mtree exclude-file tools.
//!
//! * [`fnmatch`]: byte-wise `fnmatch(3)` matching, as used by `mtree -X`
//! * [`ExcludeFile`]: load, match and append for an mtree exclude file
//! * [`Scanner`]: walks a tree without crossing file systems, reads one byte
//!   from every regular file, and records every path that fails to read (except
//!   ENOENT, which is only reported) in the exclude file
//! * [`list_children`]: sorted, deterministic directory listing
//! * [`ddmin`]: generic delta-debugging (minimal failing subset)
//!
//! Paths are handled as raw bytes in mtree's "relative to the start
//! directory" form: `"."` for the root and `"./a/b"` below it.

use crate::firmlinks::{FileId, dotdot_differs, file_id};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// fnmatch(3)-style matching on raw bytes (mtree -X files hold fnmatch patterns)
// Supports * ? [...] (with ! or ^ negation and ranges) and backslash escapes.
// Wildcards never match '/', like FNM_PATHNAME.
// ---------------------------------------------------------------------------

/// Parse a bracket expression starting at `pat[p] == b'['`.
/// Returns (does `c` match, index just past the closing ']'), or None if the
/// bracket expression is unterminated.
const fn match_bracket(pat: &[u8], p: usize, c: u8) -> Option<(bool, usize)> {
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

/// `fnmatch(3)` on bytes; wildcards do not match '/'.
#[must_use]
pub fn fnmatch(pat: &[u8], s: &[u8]) -> bool {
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

/// Escape fnmatch metacharacters so the result matches exactly `rel`.
#[must_use]
pub fn escape_pattern(rel: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rel.len() + 2);
    for &b in rel {
        if matches!(b, b'*' | b'?' | b'[' | b'\\') {
            out.push(b'\\');
        }
        out.push(b);
    }
    out
}

// ---------------------------------------------------------------------------
// Relative-path helpers
// ---------------------------------------------------------------------------

/// The root of a walk, in mtree's relative form.
pub const ROOT_REL: &[u8] = b".";

#[must_use]
pub fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// `"./a"` + `"b"` -> `"./a/b"` (and `"."` + `"b"` -> `"./b"`).
#[must_use]
pub fn child_rel(parent: &[u8], name: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(parent.len() + 1 + name.len());
    v.extend_from_slice(parent);
    v.push(b'/');
    v.extend_from_slice(name);
    v
}

/// Turn a relative form back into a real path below `root`.
#[must_use]
pub fn rel_to_path(root: &Path, rel: &[u8]) -> PathBuf {
    rel.strip_prefix(b"./").map_or_else(
        || root.to_path_buf(),
        |rest| root.join(OsStr::from_bytes(rest)),
    )
}

/// Normalise a user-supplied entry ("sw", "./sw", "sw/") to `"./sw"`.
/// Returns None for empty, ".", or absolute paths.
#[must_use]
pub fn normalize_rel(arg: &OsStr) -> Option<Vec<u8>> {
    let mut b = arg.as_bytes();
    while b.len() > 1 && b.ends_with(b"/") {
        b = &b[..b.len() - 1];
    }
    if b.is_empty() || b == b"." || b.starts_with(b"/") {
        return None;
    }
    let b = b.strip_prefix(b"./").unwrap_or(b);
    if b.is_empty() {
        return None;
    }
    let mut v = b"./".to_vec();
    v.extend_from_slice(b);
    Some(v)
}

// ---------------------------------------------------------------------------
// Exclude file
// ---------------------------------------------------------------------------

/// An mtree `-X` exclude file: fnmatch patterns, one per line.
pub struct ExcludeFile {
    path: PathBuf,
    patterns: Vec<Vec<u8>>,
    needs_newline: bool,
    out: Option<File>,
}

impl ExcludeFile {
    /// Load an exclude file, dropping blank lines and `#` comments.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read.
    pub fn load(path: &Path) -> io::Result<Self> {
        let data = fs::read(path)?;
        let needs_newline = data.last().is_some_and(|&b| b != b'\n');
        let patterns = data
            .split(|&b| b == b'\n')
            .filter(|l| !l.is_empty() && l[0] != b'#') // blank lines and comments
            .map(<[u8]>::to_vec)
            .collect();
        Ok(Self {
            path: path.to_path_buf(),
            patterns,
            needs_newline,
            out: None,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The patterns currently in effect (comments and blank lines removed).
    #[must_use]
    pub fn patterns(&self) -> &[Vec<u8>] {
        &self.patterns
    }

    /// Same rule as mtree(8) -X: a pattern containing '/' is matched against the
    /// whole path (relative to the start directory, written "./..."); otherwise
    /// against the basename only.
    #[must_use]
    pub fn is_excluded(&self, rel: &[u8], name: &[u8]) -> bool {
        self.patterns.iter().any(|pat| {
            if pat.contains(&b'/') {
                fnmatch(pat, rel)
            } else {
                fnmatch(pat, name)
            }
        })
    }

    /// Append one path as a literal pattern.
    ///
    /// The line is written immediately so progress is kept even if the program
    /// is interrupted. No comments are ever written: older mtree versions do not
    /// allow them in exclude files.
    ///
    /// # Errors
    ///
    /// Fails if the exclude file cannot be opened for appending or written.
    pub fn append(&mut self, rel: &[u8]) -> io::Result<()> {
        let mut out = match self.out.take() {
            Some(f) => f,
            None => OpenOptions::new().append(true).open(&self.path)?,
        };
        let pattern = escape_pattern(rel);
        let mut line = Vec::with_capacity(pattern.len() + 2);
        if self.needs_newline {
            line.push(b'\n');
        }
        line.extend_from_slice(&pattern);
        line.push(b'\n');
        out.write_all(&line)?;
        self.out = Some(out);
        self.needs_newline = false;
        self.patterns.push(pattern);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Error classification
// ---------------------------------------------------------------------------

/// What to do about a read error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// Put the path in the exclude file.
    Exclude,
    /// Only report it. Used for ENOENT: a path that readdir just listed but
    /// that then "does not exist" is a clue worth seeing, not something to hide.
    ReportOnly,
}

/// Every error excludes the path except ENOENT.
///
/// EACCES and EPERM (the latter is what macOS returns for SIP/TCC-protected
/// paths) both arrive as `PermissionDenied`; EIO, ENOTSUP, ETIMEDOUT, ELOOP and
/// the rest all fall under `Exclude`.
#[must_use]
pub fn classify(err: &io::Error) -> Disposition {
    if err.kind() == io::ErrorKind::NotFound {
        Disposition::ReportOnly
    } else {
        Disposition::Exclude
    }
}

/// One read error met during a scan.
#[derive(Clone, Debug)]
pub struct ReadIssue {
    pub rel: Vec<u8>,
    /// Which operation failed: "list directory", "stat", "open/read file", ...
    pub op: &'static str,
    pub errno: Option<i32>,
    pub kind: io::ErrorKind,
    pub message: String,
    pub disposition: Disposition,
    /// Whether the path was actually appended to the exclude file. False for
    /// `ReportOnly`, and for the two cases that cannot be written: names that
    /// contain a newline, and the root itself.
    pub recorded: bool,
}

impl fmt::Display for ReadIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let action = match (self.disposition, self.recorded) {
            (Disposition::Exclude, true) => "excluded",
            (Disposition::Exclude, false) => "NOT RECORDED",
            (Disposition::ReportOnly, _) => "reported only",
        };
        write!(
            f,
            "{action}: {} ({}: {})",
            lossy(&self.rel),
            self.op,
            self.message
        )
    }
}

// ---------------------------------------------------------------------------
// Scanner
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub files_read: u64,
    pub dirs_visited: u64,
    pub skipped_excluded: u64,
    pub skipped_other_fs: u64,
    pub newly_excluded: u64,
    pub report_only: u64,
    pub unrecordable: u64,
    /// Directories where `..` does not lead back to the parent (firmlinks).
    pub firmlinks: u64,
    /// Directories for which that could not be tested.
    pub firmlink_unchecked: u64,
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} files read, {} dirs, {} newly excluded, {} already excluded, \
             {} mount points skipped, {} reported only (ENOENT), {} not recordable, \
             {} firmlinks",
            self.files_read,
            self.dirs_visited,
            self.newly_excluded,
            self.skipped_excluded,
            self.skipped_other_fs,
            self.report_only,
            self.unrecordable,
            self.firmlinks
        )?;
        if self.firmlink_unchecked > 0 {
            write!(f, " ({} could not be checked)", self.firmlink_unchecked)?;
        }
        Ok(())
    }
}

/// Read one byte from a file. An empty file is fine.
///
/// # Errors
///
/// Returns any error from opening or reading the file.
pub fn read_one_byte(path: &Path) -> io::Result<()> {
    let mut f = File::open(path)?;
    let mut b = [0u8; 1];
    loop {
        match f.read(&mut b) {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Walks a tree and records unreadable paths in an [`ExcludeFile`].
///
/// It also notes the directories where stepping out with `..` does not lead
/// back to the parent, that is the firmlinks of macOS. Those are only listed
/// in [`Scanner::firmlink_dirs`]: they are readable, so they are not excluded.
pub struct Scanner {
    root: PathBuf,
    root_dev: u64,
    pub exclude: ExcludeFile,
    pub stats: Stats,
    /// Relative paths (`./a/b`) of the directories where `..` does not lead
    /// back to the parent, in the order the walk found them.
    pub firmlink_dirs: Vec<Vec<u8>>,
    /// Do not descend into the firmlinks found. They are still listed in
    /// [`Scanner::firmlink_dirs`], so that the caller can walk each of them as a
    /// tree of its own. Off by default.
    pub prune_firmlinks: bool,
    /// The test for a firmlink: does `..` from the directory lead somewhere
    /// other than the given parent? Replaceable for tests, because a Linux
    /// machine has nothing that behaves like a firmlink.
    pub(crate) dotdot_test: fn(&Path, FileId) -> io::Result<bool>,
}

impl Scanner {
    /// Create a scanner for `root`; its device id is the file-system boundary.
    ///
    /// # Errors
    ///
    /// Fails if `root` cannot be examined.
    pub fn new(root: &Path, exclude: ExcludeFile) -> io::Result<Self> {
        Ok(Self {
            root: root.to_path_buf(),
            root_dev: root_dev(root)?,
            exclude,
            stats: Stats::default(),
            firmlink_dirs: Vec::new(),
            prune_firmlinks: false,
            dotdot_test: dotdot_differs,
        })
    }

    fn handle(
        &mut self,
        rel: &[u8],
        op: &'static str,
        err: &io::Error,
        sink: &mut dyn FnMut(&ReadIssue),
    ) -> io::Result<()> {
        let disposition = classify(err);
        let mut recorded = false;
        match disposition {
            Disposition::Exclude => {
                if rel == ROOT_REL || rel.contains(&b'\n') {
                    // Excluding "." would exclude everything; a newline cannot
                    // be written to a line-based file.
                    self.stats.unrecordable += 1;
                } else {
                    // Failing to write the exclude file is the one fatal error.
                    self.exclude.append(rel)?;
                    recorded = true;
                    self.stats.newly_excluded += 1;
                }
            }
            Disposition::ReportOnly => self.stats.report_only += 1,
        }
        sink(&ReadIssue {
            rel: rel.to_vec(),
            op,
            errno: err.raw_os_error(),
            kind: err.kind(),
            message: err.to_string(),
            disposition,
            recorded,
        });
        Ok(())
    }

    /// Record `dir` if stepping out of it with `..` does not lead to its
    /// parent. Returns whether it is a firmlink; a directory that cannot be
    /// tested counts as an ordinary one.
    fn note_if_firmlink(&mut self, dir: &Path, rel: &[u8], parent_id: Option<FileId>) -> bool {
        let Some(parent_id) = parent_id else {
            self.stats.firmlink_unchecked += 1;
            return false;
        };
        match (self.dotdot_test)(dir, parent_id) {
            Ok(true) => {
                self.firmlink_dirs.push(rel.to_vec());
                self.stats.firmlinks += 1;
                true
            }
            Ok(false) => false,
            Err(_) => {
                self.stats.firmlink_unchecked += 1;
                false
            }
        }
    }

    /// Walk the tree, passing every read error to `sink`.
    ///
    /// # Errors
    ///
    /// Only an error on the root itself, or an inability to write the exclude
    /// file, aborts the walk.
    pub fn scan(&mut self, sink: &mut dyn FnMut(&ReadIssue)) -> io::Result<()> {
        // (absolute path, path relative to root in "./a/b" form)
        let mut stack: Vec<(PathBuf, Vec<u8>)> = vec![(self.root.clone(), ROOT_REL.to_vec())];

        while let Some((dir, rel_dir)) = stack.pop() {
            let rd = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) if rel_dir == ROOT_REL => return Err(e), // cannot even list the root
                Err(e) => {
                    self.handle(&rel_dir, "list directory", &e, sink)?;
                    continue;
                }
            };
            self.stats.dirs_visited += 1;
            // What `..` has to lead back to from each directory listed here.
            let parent_id = file_id(&dir).ok();

            for entry in rd {
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) => {
                        if rel_dir == ROOT_REL {
                            return Err(e);
                        }
                        self.handle(&rel_dir, "read directory entry", &e, sink)?;
                        break; // a failing readdir may keep failing
                    }
                };
                let name = entry.file_name();
                let name_b = name.as_bytes();
                let rel = child_rel(&rel_dir, name_b);

                if self.exclude.is_excluded(&rel, name_b) {
                    self.stats.skipped_excluded += 1;
                    continue;
                }

                let ft = match entry.file_type() {
                    Ok(ft) => ft,
                    Err(e) => {
                        self.handle(&rel, "stat", &e, sink)?;
                        continue;
                    }
                };
                let path = entry.path();

                if ft.is_dir() {
                    // Never cross a file-system boundary: a directory on a
                    // different device is a mount point; don't descend.
                    match fs::symlink_metadata(&path) {
                        Ok(md) if md.dev() == self.root_dev => {
                            let firmlink = self.note_if_firmlink(&path, &rel, parent_id);
                            if !(firmlink && self.prune_firmlinks) {
                                stack.push((path, rel));
                            }
                        }
                        Ok(_) => self.stats.skipped_other_fs += 1,
                        Err(e) => self.handle(&rel, "stat", &e, sink)?,
                    }
                } else if ft.is_file() {
                    match read_one_byte(&path) {
                        Ok(()) => self.stats.files_read += 1,
                        Err(e) => self.handle(&rel, "open/read file", &e, sink)?,
                    }
                }
                // symlinks, fifos, sockets, devices: not followed, not opened
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Directory listing
// ---------------------------------------------------------------------------

/// The device id of `root` (symlinks followed), used as the file-system boundary.
///
/// # Errors
///
/// Fails if `root` cannot be examined.
pub fn root_dev(root: &Path) -> io::Result<u64> {
    Ok(fs::metadata(root)?.dev())
}

/// One entry of a directory listing.
#[derive(Clone, Debug)]
pub struct DirChild {
    pub rel: Vec<u8>,
    pub is_dir: bool,
    /// For directories: lives on the same device as the root (not a mount point).
    pub same_dev: bool,
}

impl DirChild {
    /// A directory that mtree -x would descend into.
    #[must_use]
    pub const fn expandable(&self) -> bool {
        self.is_dir && self.same_dev
    }
}

/// List the children of `rel` (relative to `root`), sorted by name so that
/// callers behave deterministically from run to run.
///
/// # Errors
///
/// Fails if the directory cannot be listed.
pub fn list_children(root: &Path, rel: &[u8], root_dev: u64) -> io::Result<Vec<DirChild>> {
    let dir = rel_to_path(root, rel);
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        let same_dev =
            is_dir && fs::symlink_metadata(entry.path()).is_ok_and(|m| m.dev() == root_dev);
        out.push(DirChild {
            rel: child_rel(rel, name.as_bytes()),
            is_dir,
            same_dev,
        });
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Delta debugging
// ---------------------------------------------------------------------------

fn split_even<T: Clone>(v: &[T], n: usize) -> Vec<Vec<T>> {
    let base = v.len() / n;
    let extra = v.len() % n;
    let mut out = Vec::with_capacity(n);
    let mut start = 0;
    for i in 0..n {
        let size = base + usize::from(i < extra);
        out.push(v[start..start + size].to_vec());
        start += size;
    }
    out
}

/// Zeller's ddmin: find a 1-minimal failing subset of `items`.
///
/// `test` returns `true` when a subset still fails. Precondition: `test(items)`
/// is true. Unlike a plain halving search this also copes with failures that
/// need several items together. The order of `items` is preserved.
///
/// # Errors
///
/// Returns the first error produced by `test`.
pub fn ddmin<T: Clone>(
    items: &[T],
    test: &mut dyn FnMut(&[T]) -> io::Result<bool>,
) -> io::Result<Vec<T>> {
    if test(&[])? {
        return Ok(Vec::new());
    }
    let mut c: Vec<T> = items.to_vec();
    let mut n = 2usize;
    while c.len() >= 2 {
        let n_eff = n.min(c.len());
        let chunks = split_even(&c, n_eff);
        let mut reduced = false;

        // Reduce to a single chunk.
        for ch in &chunks {
            if test(ch)? {
                c.clone_from(ch);
                n = 2;
                reduced = true;
                break;
            }
        }
        // Reduce to a complement. With only two chunks the complements are the
        // chunks themselves, so there is nothing new to try.
        if !reduced && n_eff > 2 {
            for i in 0..chunks.len() {
                let comp: Vec<T> = chunks
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .flat_map(|(_, ch)| ch.iter().cloned())
                    .collect();
                if test(&comp)? {
                    c = comp;
                    n = (n_eff - 1).max(2);
                    reduced = true;
                    break;
                }
            }
        }
        // Otherwise increase granularity, or stop when it cannot get finer.
        if !reduced {
            if n_eff >= c.len() {
                break;
            }
            n = (n_eff * 2).min(c.len());
        }
    }
    Ok(c)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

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

    #[test]
    fn escaped_paths_match_only_themselves() {
        for p in ["./we*ird[1]?.txt", "./back\\slash", "./plain"] {
            let pat = escape_pattern(p.as_bytes());
            assert!(fnmatch(&pat, p.as_bytes()), "{p}");
            assert!(!fnmatch(&pat, b"./weXird1X.txt"), "{p}");
        }
    }

    #[test]
    fn rel_helpers() {
        assert_eq!(child_rel(b".", b"a"), b"./a");
        assert_eq!(child_rel(b"./a", b"b"), b"./a/b");
        assert_eq!(normalize_rel(OsStr::new("sw")).unwrap(), b"./sw");
        assert_eq!(normalize_rel(OsStr::new("./sw/")).unwrap(), b"./sw");
        assert!(normalize_rel(OsStr::new("/abs")).is_none());
        assert!(normalize_rel(OsStr::new(".")).is_none());
        assert_eq!(
            rel_to_path(Path::new("/r"), b"./a/b"),
            PathBuf::from("/r/a/b")
        );
        assert_eq!(rel_to_path(Path::new("/r"), b"."), PathBuf::from("/r"));
    }

    #[test]
    fn classification_excludes_everything_but_enoent() {
        use io::ErrorKind::*;
        assert_eq!(
            classify(&io::Error::from(NotFound)),
            Disposition::ReportOnly
        );
        for k in [PermissionDenied, TimedOut, Other, Unsupported, InvalidInput] {
            assert_eq!(classify(&io::Error::from(k)), Disposition::Exclude, "{k:?}");
        }
        // EPERM (1) as macOS reports it for SIP-protected files, and EIO (5).
        assert_eq!(
            classify(&io::Error::from_raw_os_error(1)),
            Disposition::Exclude
        );
        assert_eq!(
            classify(&io::Error::from_raw_os_error(5)),
            Disposition::Exclude
        );
        assert_eq!(
            classify(&io::Error::from_raw_os_error(2)),
            Disposition::ReportOnly
        );
    }

    // ---- ddmin ----

    fn run_ddmin(n: usize, needed: &[usize]) -> (Vec<usize>, usize) {
        let items: Vec<usize> = (0..n).collect();
        let mut calls = 0;
        let out = ddmin(&items, &mut |s: &[usize]| {
            calls += 1;
            Ok(needed.iter().all(|x| s.contains(x)))
        })
        .unwrap();
        (out, calls)
    }

    #[test]
    fn ddmin_single_culprit() {
        for culprit in 0..17 {
            let (out, calls) = run_ddmin(17, &[culprit]);
            assert_eq!(out, vec![culprit]);
            assert!(calls <= 12, "{calls} calls for {culprit}");
        }
    }

    #[test]
    fn ddmin_needs_several_items_together() {
        assert_eq!(run_ddmin(17, &[3, 11]).0, vec![3, 11]);
        assert_eq!(run_ddmin(9, &[0, 4, 8]).0, vec![0, 4, 8]);
        assert_eq!(run_ddmin(2, &[0, 1]).0, vec![0, 1]);
    }

    #[test]
    fn ddmin_always_failing_and_trivial_inputs() {
        assert_eq!(run_ddmin(5, &[]).0, Vec::<usize>::new());
        assert_eq!(run_ddmin(1, &[0]).0, vec![0]);
        assert_eq!(run_ddmin(0, &[]).0, Vec::<usize>::new());
    }

    // ---- scanner / listing, on a real temporary tree ----

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir()
                .join(format!("duckdb-mtree-test-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn scanner_skips_excluded_ignores_symlinks_and_appends_nothing_when_clean() {
        let t = TempDir::new("scan");
        let root = t.0.join("root");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::create_dir_all(root.join("skipme")).unwrap();
        fs::write(root.join("a/one"), "x").unwrap();
        fs::write(root.join("a/b/two"), "y").unwrap();
        fs::write(root.join("a/empty"), "").unwrap();
        fs::write(root.join("skipme/never"), "z").unwrap();
        symlink(&root, root.join("a/loop")).unwrap(); // must not be followed
        symlink("/nonexistent", root.join("dangling")).unwrap();

        let excl = t.0.join("excl.txt");
        fs::write(&excl, "# a comment\n./skipme").unwrap(); // no trailing newline
        let ex = ExcludeFile::load(&excl).unwrap();
        assert_eq!(ex.patterns().len(), 1);

        let mut sc = Scanner::new(&root, ex).unwrap();
        let mut issues = Vec::new();
        sc.scan(&mut |i| issues.push(i.clone())).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(sc.stats.files_read, 3);
        assert_eq!(sc.stats.skipped_excluded, 1);
        // An ordinary tree has no firmlinks, and every directory could be tested.
        assert!(sc.firmlink_dirs.is_empty());
        assert_eq!(sc.stats.firmlinks, 0);
        assert_eq!(sc.stats.firmlink_unchecked, 0);
        assert_eq!(fs::read(&excl).unwrap(), b"# a comment\n./skipme");
    }

    #[test]
    fn scanner_can_stop_at_firmlinks() {
        let t = TempDir::new("prune");
        let root = t.0.join("root");
        fs::create_dir_all(root.join("a/fl/deep")).unwrap();
        fs::create_dir_all(root.join("fl")).unwrap();
        fs::write(root.join("a/one"), "x").unwrap();
        fs::write(root.join("a/fl/inside"), "y").unwrap();
        fs::write(root.join("a/fl/deep/more"), "y").unwrap();
        fs::write(root.join("fl/top"), "y").unwrap();
        let excl = t.0.join("excl.txt");
        fs::write(&excl, "").unwrap();

        // Any directory called `fl` stands in for a firmlink.
        let standin: fn(&Path, FileId) -> io::Result<bool> =
            |dir, _| Ok(dir.file_name() == Some(OsStr::new("fl")));

        for prune in [false, true] {
            let mut sc = Scanner::new(&root, ExcludeFile::load(&excl).unwrap()).unwrap();
            sc.dotdot_test = standin;
            sc.prune_firmlinks = prune;
            sc.scan(&mut |i| panic!("{i}")).unwrap();
            let mut found = sc.firmlink_dirs.clone();
            found.sort();
            assert_eq!(found, vec![b"./a/fl".to_vec(), b"./fl".to_vec()]);
            // Pruned: only `a/one` is read. Not pruned: everything is.
            assert_eq!(sc.stats.files_read, if prune { 1 } else { 4 }, "{prune}");
        }
    }

    #[test]
    fn exclude_append_adds_newline_and_escapes() {
        let t = TempDir::new("append");
        let excl = t.0.join("excl.txt");
        fs::write(&excl, "./one").unwrap();
        let mut ex = ExcludeFile::load(&excl).unwrap();
        ex.append(b"./we*ird[1]").unwrap();
        ex.append(b"./two").unwrap();
        assert_eq!(
            fs::read(&excl).unwrap(),
            b"./one\n./we\\*ird\\[1]\n./two\n".to_vec()
        );
        assert!(ex.is_excluded(b"./we*ird[1]", b"we*ird[1]"));
        assert!(!ex.is_excluded(b"./weXird1", b"weXird1"));
    }

    #[test]
    fn list_children_is_sorted_and_flags_dirs() {
        let t = TempDir::new("list");
        let root = t.0.join("root");
        fs::create_dir_all(root.join("zdir")).unwrap();
        fs::write(root.join("b"), "").unwrap();
        fs::write(root.join("a"), "").unwrap();
        let dev = root_dev(&root).unwrap();
        let kids = list_children(&root, b".", dev).unwrap();
        let names: Vec<_> = kids.iter().map(|k| lossy(&k.rel)).collect();
        assert_eq!(names, ["./a", "./b", "./zdir"]);
        assert!(kids[2].expandable() && !kids[0].expandable());
        let sub = list_children(&root, b"./zdir", dev).unwrap();
        assert!(sub.is_empty());
    }
}
