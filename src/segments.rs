//! Walking a volume that has firmlinks as several trees, called *segments*.
//!
//! mtree(8) goes wrong after it has walked a firmlink (see "Firmlinks on the
//! Data volume" in the README). The way round it is not to let it walk one:
//!
//! * the **main** segment is the volume's root with every firmlink excluded;
//! * every firmlink is a segment of its own, started with `-p <volume>/<firmlink>`.
//!   Inside a segment `..` never leaves a firmlink, because the segment's own
//!   root is the only one in it. Firmlinks nested in a segment are excluded from
//!   it and become segments in their turn.
//!
//! This module holds what is needed to do that:
//!
//! * [`derive_patterns`]: the exclude patterns of the user, as they apply to
//!   a segment (patterns are relative to the directory mtree starts in)
//! * [`scan_segments`]: finds the segments, reading one byte of every file like
//!   `mtree-exclude-disallowed-files` does, with one exclude file per segment
//! * [`run_segment`]: runs mtree over one segment
//! * [`verify_segment`]: compares the root entry of a report with the directory
//! * [`combine_sql`] and [`import_script`]: put the segments back together
//!
//! Everything is kept in a work directory and every step can be repeated: a
//! scan or a report that is finished is not made again.
//!
//! ```text
//! <work>/root.txt                     the tree that was split
//! <work>/segments/main/               the volume's root
//! <work>/segments/seg-Applications/   one directory per firmlink
//!     exclude.txt      user patterns for this segment + paths found unreadable
//!     children.txt     firmlinks directly inside it (relative to the segment)
//!     scan-report.txt  every error of the scan
//!     scan.done        marker: the scan finished
//!     run-exclude.txt  exclude.txt + the firmlinks inside it; given to mtree
//!     report.mtree     the finished report (report.mtree.partial while running)
//!     stderr.txt       what mtree wrote to stderr
//! ```

use crate::disallowed::{
    Disposition, ExcludeFile, ROOT_REL, Scanner, escape_pattern, fnmatch, lossy, rel_to_path,
};
use crate::firmlinks::FileId;
use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The name of the segment that is the volume's root.
pub const MAIN: &str = "main";

/// The function that tells whether a directory is a firmlink: whether `..`
/// leads somewhere other than the given parent.
pub type DotdotTest = fn(&Path, FileId) -> io::Result<bool>;

// ---------------------------------------------------------------------------
// Names and paths
// ---------------------------------------------------------------------------

/// The name of a segment's directory in the work directory.
///
/// It is `main` for the root, else `seg-` and the path without its `./`, with everything but letters, digits
/// and `._-` written as `%XX`. Different paths give different names.
///
/// # Errors
///
/// Fails if the name would be too long for a file name.
pub fn segment_name(rel: &[u8]) -> Result<String> {
    if rel == ROOT_REL {
        return Ok(MAIN.to_string());
    }
    let Some(rest) = rel.strip_prefix(b"./") else {
        bail!("{} is not a path of the form ./a/b", lossy(rel));
    };
    let mut name = String::from("seg-");
    for &b in rest {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
            name.push(char::from(b));
        } else {
            let _ = write!(name, "%{b:02X}");
        }
    }
    if name.len() > 200 {
        bail!(
            "the path {} is too long to name a directory after",
            lossy(rel)
        );
    }
    Ok(name)
}

/// A path found inside the segment `seg`, as a path of the whole volume:
/// `./usr/local` + `./bin` -> `./usr/local/bin`.
#[must_use]
pub fn join_rel(seg: &[u8], inner: &[u8]) -> Vec<u8> {
    if seg == ROOT_REL {
        return inner.to_vec();
    }
    let mut v = seg.to_vec();
    v.extend_from_slice(inner.strip_prefix(b".").unwrap_or(inner));
    v
}

/// The exclude patterns of the user, as they apply inside the segment `seg`.
///
/// mtree matches a pattern that contains a `/` against the path relative to the
/// directory it starts in, and any other pattern against the name only. So:
///
/// * a pattern without `/` applies in every segment unchanged;
/// * a pattern with `/` applies to a segment if its first components match the
///   segment's path, and is then written relative to the segment:
///   `./private/var/db/SystemKey` becomes `./var/db/SystemKey` in `./private`;
/// * any other pattern is left out. That includes a pattern that matches the
///   segment itself or a directory above it: such a segment is not walked at all.
///
/// Matching is done component by component, which is what `fnmatch(3)` with
/// `FNM_PATHNAME` does as well: a wildcard never stands for a `/`.
#[must_use]
pub fn derive_patterns(patterns: &[Vec<u8>], seg: &[u8]) -> Vec<Vec<u8>> {
    if seg == ROOT_REL {
        return patterns.to_vec();
    }
    let seg_parts: Vec<&[u8]> = seg.split(|&b| b == b'/').collect();
    let mut out = Vec::new();
    for pat in patterns {
        if !pat.contains(&b'/') {
            out.push(pat.clone());
            continue;
        }
        let parts: Vec<&[u8]> = pat.split(|&b| b == b'/').collect();
        if parts.len() <= seg_parts.len()
            || !seg_parts.iter().zip(&parts).all(|(s, p)| fnmatch(p, s))
        {
            continue;
        }
        let mut v = b".".to_vec();
        for p in &parts[seg_parts.len()..] {
            v.push(b'/');
            v.extend_from_slice(p);
        }
        out.push(v);
    }
    out
}

/// The inode of the first entry of a report, which has to be `.`: the
/// directory the report was started in. `None` if the report has no such
/// entry in the text given, or no `inode` keyword.
#[must_use]
pub fn root_inode(report: &[u8]) -> Option<u64> {
    let mut entry: Vec<u8> = Vec::new();
    let mut in_entry = false;
    for line in report.split(|&b| b == b'\n') {
        if !in_entry {
            let t = line.trim_ascii_start();
            if t.is_empty() || t[0] == b'#' || t[0] == b'/' {
                continue;
            }
            in_entry = true;
        }
        // A line ending in a backslash goes on in the next one.
        let (text, more) = line
            .strip_suffix(b"\\")
            .map_or((line, false), |l| (l, true));
        entry.extend_from_slice(text);
        entry.push(b' ');
        if !more {
            break;
        }
    }
    let mut words = entry
        .split(u8::is_ascii_whitespace)
        .filter(|w| !w.is_empty());
    if words.next()? != b"." {
        return None;
    }
    words.find_map(|w| {
        std::str::from_utf8(w.strip_prefix(b"inode=")?)
            .ok()?
            .parse()
            .ok()
    })
}

/// `s` as an SQL string literal.
#[must_use]
pub fn sql_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// `s` as one word for a POSIX shell.
#[must_use]
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

// ---------------------------------------------------------------------------
// The segments
// ---------------------------------------------------------------------------

/// What the tool is asked to do.
pub struct Config {
    /// The volume, e.g. `/System/Volumes/Data/`.
    pub root: PathBuf,
    /// The user's exclude file. It is only read.
    pub user_exclude: PathBuf,
    /// Where everything is kept.
    pub work: PathBuf,
    /// The mtree command without `-X` and `-p`, which are added for each segment.
    pub command: Vec<OsString>,
}

/// One tree that mtree is run over.
#[derive(Clone, Debug)]
pub struct Segment {
    /// Where it is on the volume, in mtree's form: `.` or `./usr/local`.
    pub rel: Vec<u8>,
    /// `main` or `seg-...`
    pub name: String,
    /// Its directory in the work directory.
    pub dir: PathBuf,
    /// The firmlinks directly inside it, relative to it (`./a`).
    pub children: Vec<Vec<u8>>,
    /// What the scan of it counted.
    pub stats: String,
}

impl Segment {
    #[must_use]
    pub fn path(&self, root: &Path) -> PathBuf {
        rel_to_path(root, &self.rel)
    }
    #[must_use]
    pub fn report(&self) -> PathBuf {
        self.dir.join("report.mtree")
    }
    #[must_use]
    pub fn is_main(&self) -> bool {
        self.rel == ROOT_REL
    }
}

fn segment_dir(cfg: &Config, rel: &[u8]) -> Result<(String, PathBuf)> {
    let name = segment_name(rel)?;
    let dir = cfg.work.join("segments").join(&name);
    Ok((name, dir))
}

/// Write a file in one piece, so that a crash never leaves half of it.
fn write_atomically(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    fs::rename(tmp, path)
}

fn lines(items: &[Vec<u8>]) -> Vec<u8> {
    let mut v = Vec::new();
    for i in items {
        v.extend_from_slice(i);
        v.push(b'\n');
    }
    v
}

/// Scan one segment: returns the firmlinks directly inside it (relative to
/// it, sorted) and what the scan counted.
fn scan_one(
    cfg: &Config,
    dotdot: DotdotTest,
    rel: &[u8],
    name: &str,
    dir: &Path,
    user: &ExcludeFile,
    log: &mut dyn FnMut(&str),
) -> Result<(Vec<Vec<u8>>, String)> {
    let exclude_path = dir.join("exclude.txt");
    if !exclude_path.exists() {
        write_atomically(
            &exclude_path,
            &lines(&derive_patterns(user.patterns(), rel)),
        )?;
    }
    let mut report = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("scan-report.txt"))?;
    let mut scanner = Scanner::new(
        &rel_to_path(&cfg.root, rel),
        ExcludeFile::load(&exclude_path)?,
    )
    .with_context(|| format!("cannot examine {}", lossy(rel)))?;
    scanner.prune_firmlinks = true;
    scanner.dotdot_test = dotdot;
    let mut write_err: Option<io::Error> = None;
    scanner
        .scan(&mut |issue| {
            log(&format!("  {name}: {issue}"));
            let action = match issue.disposition {
                Disposition::Exclude => "exclude",
                Disposition::ReportOnly => "report-only",
            };
            if let Err(e) = writeln!(
                report,
                "{action}\t{}\t{}\t{}\t{}",
                issue.op,
                lossy(&issue.rel),
                issue
                    .errno
                    .map_or_else(|| "-".to_string(), |n| n.to_string()),
                issue.message
            ) {
                write_err.get_or_insert(e);
            }
        })
        .with_context(|| format!("scanning {}", lossy(rel)))?;
    if let Some(e) = write_err {
        return Err(e.into());
    }
    let mut children = scanner.firmlink_dirs.clone();
    if let Some(bad) = children.iter().find(|c| c.contains(&b'\n')) {
        bail!(
            "the firmlink {:?} has a newline in its name, which cannot be handled",
            lossy(bad)
        );
    }
    children.sort();
    Ok((children, scanner.stats.to_string()))
}

/// Find the segments of the volume, scanning each of them.
///
/// The scan of a segment reads one byte of every file (symbolic links and
/// special files are left alone), never crosses a file system, honours the
/// exclude patterns, and adds every path it cannot read to the segment's own
/// exclude file, the way `mtree-exclude-disallowed-files` does. It does not
/// enter a firmlink: it notes it, and the firmlink is scanned as a segment.
///
/// A segment whose scan has finished is not scanned again. To redo one, delete
/// its `scan.done`.
///
/// # Errors
///
/// Fails if a segment's root cannot be listed, if the work directory cannot
/// be written, or if the work directory belongs to another tree.
pub fn scan_segments(
    cfg: &Config,
    dotdot: DotdotTest,
    log: &mut dyn FnMut(&str),
) -> Result<Vec<Segment>> {
    fs::create_dir_all(cfg.work.join("segments"))
        .with_context(|| format!("creating {}", cfg.work.display()))?;
    let root_file = cfg.work.join("root.txt");
    match fs::read(&root_file) {
        Ok(old) if old != cfg.root.as_os_str().as_bytes() => bail!(
            "{} was made for {}, not for {}; use another work directory",
            cfg.work.display(),
            String::from_utf8_lossy(&old),
            cfg.root.display()
        ),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            write_atomically(&root_file, cfg.root.as_os_str().as_bytes())?;
        }
        Err(e) => return Err(e.into()),
    }
    let user = ExcludeFile::load(&cfg.user_exclude)
        .with_context(|| format!("reading {}", cfg.user_exclude.display()))?;

    let mut done = Vec::new();
    let mut queue: VecDeque<Vec<u8>> = VecDeque::from([ROOT_REL.to_vec()]);
    while let Some(rel) = queue.pop_front() {
        let (name, dir) = segment_dir(cfg, &rel)?;
        fs::create_dir_all(&dir)?;
        let marker = dir.join("scan.done");
        let children_file = dir.join("children.txt");

        let (children, stats) = if marker.exists() {
            let children: Vec<Vec<u8>> = fs::read(&children_file)
                .with_context(|| format!("reading {}", children_file.display()))?
                .split(|&b| b == b'\n')
                .filter(|l| !l.is_empty())
                .map(<[u8]>::to_vec)
                .collect();
            let stats = String::from_utf8_lossy(&fs::read(&marker)?)
                .trim()
                .to_string();
            log(&format!("{name}: scanned before ({stats})"));
            (children, stats)
        } else {
            log(&format!("{name}: scanning {}", lossy(&rel)));
            let (children, stats) = scan_one(cfg, dotdot, &rel, &name, &dir, &user, log)?;
            log(&format!("{name}: done: {stats}"));
            write_atomically(&children_file, &lines(&children))?;
            write_atomically(&marker, stats.as_bytes())?;
            (children, stats)
        };

        for c in &children {
            queue.push_back(join_rel(&rel, c));
        }
        done.push(Segment {
            rel,
            name,
            dir,
            children,
            stats,
        });
    }
    Ok(done)
}

// ---------------------------------------------------------------------------
// Running mtree
// ---------------------------------------------------------------------------

/// What happened to one segment's report.
#[derive(Debug)]
pub enum RunOutcome {
    /// The report was already there.
    Existing,
    /// mtree ran and the report is complete.
    Made(Duration),
    /// mtree exited with an error or wrote to stderr. The first line of its
    /// stderr, or its exit status. The report is not kept as `report.mtree`.
    Failed(String),
}

/// The exclude file for the mtree run of a segment: the file the scan made,
/// and every firmlink inside the segment, because those are segments of their
/// own and cannot be walked from here.
///
/// # Errors
///
/// Fails if a file cannot be read or written.
pub fn write_run_exclude(seg: &Segment) -> io::Result<PathBuf> {
    let mut text = fs::read(seg.dir.join("exclude.txt"))?;
    if text.last().is_some_and(|&b| b != b'\n') {
        text.push(b'\n');
    }
    for c in &seg.children {
        text.extend_from_slice(&escape_pattern(c));
        text.push(b'\n');
    }
    let path = seg.dir.join("run-exclude.txt");
    write_atomically(&path, &text)?;
    Ok(path)
}

/// Run mtree over a segment.
///
/// Nothing is run if the segment's report exists. The command is `cfg.command` followed by `-X <run-exclude.txt> -p <the segment>`; standard
/// output becomes the report. As in `mtree-bisect`, anything written to
/// standard error counts as a failure.
///
/// # Errors
///
/// Fails only if mtree cannot be started or a file cannot be written. An
/// mtree that fails is a [`RunOutcome::Failed`].
pub fn run_segment(cfg: &Config, seg: &Segment) -> io::Result<RunOutcome> {
    if seg.report().exists() {
        return Ok(RunOutcome::Existing);
    }
    let exclude = write_run_exclude(seg)?;
    let partial = seg.dir.join("report.mtree.partial");
    let t0 = Instant::now();
    let out = Command::new(&cfg.command[0])
        .args(&cfg.command[1..])
        .arg("-X")
        .arg(&exclude)
        .arg("-p")
        .arg(seg.path(&cfg.root))
        .stdin(Stdio::null())
        .stdout(File::create(&partial)?)
        .output()?;
    fs::write(seg.dir.join("stderr.txt"), &out.stderr)?;
    if out.status.success() && out.stderr.is_empty() {
        fs::rename(&partial, seg.report())?;
        return Ok(RunOutcome::Made(t0.elapsed()));
    }
    let first = String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map_or_else(|| out.status.to_string(), str::to_string);
    Ok(RunOutcome::Failed(first))
}

// ---------------------------------------------------------------------------
// Checking what was made
// ---------------------------------------------------------------------------

/// Whether a report is of the directory it was meant to be of.
#[derive(Debug, PartialEq, Eq)]
pub enum Verification {
    /// The report's root entry has the inode of the directory.
    Matches(u64),
    /// It has another one: the report is of a different directory.
    Differs { report: u64, directory: u64 },
    /// The report has no `inode` for its root entry (the `inode` keyword was not
    /// asked for), so nothing can be said.
    NoInode,
    /// There is no report.
    NoReport,
}

/// Compare the root entry of the segment's report with the segment's directory
/// as `stat` shows it. For a firmlink these are the same only if mtree really
/// started in the firmlink.
///
/// # Errors
///
/// Fails if the directory or the report cannot be read.
pub fn verify_segment(cfg: &Config, seg: &Segment) -> io::Result<Verification> {
    let mut head = Vec::new();
    match File::open(seg.report()) {
        Ok(f) => {
            f.take(1 << 16).read_to_end(&mut head)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Verification::NoReport),
        Err(e) => return Err(e),
    }
    // Only whole lines: the end of the text read may be in the middle of one.
    if let Some(n) = head.iter().rposition(|&b| b == b'\n') {
        head.truncate(n + 1);
    }
    let directory = fs::metadata(seg.path(&cfg.root))?.ino();
    Ok(match root_inode(&head) {
        None => Verification::NoInode,
        Some(i) if i == directory => Verification::Matches(i),
        Some(report) => Verification::Differs { report, directory },
    })
}

// ---------------------------------------------------------------------------
// Putting the segments back together
// ---------------------------------------------------------------------------

/// Where the database of a segment goes.
#[must_use]
pub fn db_path(work: &Path, seg: &Segment) -> PathBuf {
    work.join("db").join(format!("{}.duckdb", seg.name))
}

fn utf8(rel: &[u8]) -> Result<&str> {
    std::str::from_utf8(rel).with_context(|| format!("{} is not valid UTF-8", lossy(rel)))
}

/// SQL that puts the segments' databases together again.
///
/// It attaches them, read-only, and defines the temporary view `mtree_all`: every entry of every `mtree_entries`, with the
/// column `segment` added and `path` made a path of the whole volume (the
/// segment's own root entry `.` becomes the firmlink, e.g. `./Applications`).
/// The rows without a path are left out: they stand for the `..` lines that
/// close a directory, and are kept in the databases only so that the report
/// can be exported again. `source_line` is the line in that segment's report and is only unique
/// together with `segment`.
///
/// # Errors
///
/// Fails if a path is not valid UTF-8.
pub fn combine_sql(work: &Path, segments: &[Segment]) -> Result<String> {
    let mut sql = String::from(
        "-- Made by mtree-segments. In the duckdb shell:  .read combine.sql\n\
         -- or:  duckdb -init combine.sql\n",
    );
    let mut selects = Vec::new();
    for (i, seg) in segments.iter().enumerate() {
        let db = db_path(work, seg);
        let db = db
            .to_str()
            .with_context(|| format!("{} is not valid UTF-8", db.display()))?;
        let _ = writeln!(sql, "ATTACH {} AS s{i} (READ_ONLY);", sql_quote(db));
        let name = sql_quote(&seg.name);
        selects.push(if seg.is_main() {
            format!("SELECT {name} AS segment, * FROM s{i}.mtree_entries WHERE path IS NOT NULL")
        } else {
            let rel = sql_quote(utf8(&seg.rel)?);
            format!(
                "SELECT {name} AS segment, * REPLACE (\n    \
                 CASE WHEN path = '.' THEN {rel} ELSE {rel} || substr(path, 2) END AS path)\n  \
                 FROM s{i}.mtree_entries WHERE path IS NOT NULL"
            )
        });
    }
    let _ = write!(
        sql,
        "CREATE OR REPLACE TEMP VIEW mtree_all AS\n{};\n",
        selects.join("\nUNION ALL BY NAME\n")
    );
    Ok(sql)
}

/// A shell script that imports every segment's report into its own database
/// with `importer` (the `duckdb-mtree` program). Existing databases are
/// replaced, because the importer refuses to add to one.
///
/// # Errors
///
/// Fails if a path is not valid UTF-8.
pub fn import_script(work: &Path, segments: &[Segment], importer: &str) -> Result<String> {
    let mut sh = String::from("#!/bin/sh\n# Made by mtree-segments.\nset -eu\n");
    let db_dir = work.join("db");
    let _ = writeln!(
        sh,
        "mkdir -p {}",
        sh_quote(utf8(db_dir.as_os_str().as_bytes())?)
    );
    for seg in segments {
        let report = seg.report();
        let db = db_path(work, seg);
        let stage = work.join("db").join(format!("{}_staged.parquet", seg.name));
        let [report, db, stage] = [report, db, stage].map(|p| p.to_string_lossy().into_owned());
        let _ = writeln!(
            sh,
            "rm -f {} {}.wal {}",
            sh_quote(&db),
            sh_quote(&db),
            sh_quote(&stage)
        );
        let _ = writeln!(
            sh,
            "{} import {} {} {}",
            sh_quote(importer),
            sh_quote(&report),
            sh_quote(&db),
            sh_quote(&stage)
        );
    }
    Ok(sh)
}
