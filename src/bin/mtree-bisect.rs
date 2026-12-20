//! `mtree-bisect` finds which part of a tree makes `mtree` fail, by running the real
//! `mtree` over smaller and smaller subsets of the tree.
//!
//! ```text
//! mtree-bisect -p <root> -X <exclude-file> -w <workdir> [-k <entry>]... [-m <text>] -- <command...>
//! ```
//!
//! # When to use it
//!
//! Some mtree failures are not caused by an unreadable path, so
//! `mtree-exclude-disallowed-files` cannot fix them. For example, mtree may stop with
//!
//! ```text
//! mtree: sw: No such file or directory
//! ```
//!
//! although `sw` exists, can be listed, and walks fine when mtree is pointed at it
//! alone. The error appears only when some *other* part of the tree is walked as
//! well. Something in that other part changes how mtree treats `sw`, and you do not
//! know what. Finding it by hand means excluding half of the top-level directories,
//! running mtree, and repeating, and every full run can take an hour. This program
//! does that search for you.
//!
//! It was built to track down exactly that failure, which turned out to come from
//! firmlinks and which `mtree-segments` now avoids. If a result is a firmlink, or
//! lies inside one, it is marked as such: the failure then comes from how mtree
//! behaves after leaving a firmlink, not from the contents of the path.
//!
//! # What it does
//!
//! 1. **Scan.** It reads one byte from every regular file under `-p`, never
//!    crossing file systems, just like `mtree-exclude-disallowed-files`. Every path
//!    that fails, except for `ENOENT`, is added to a *working copy* of your exclude
//!    file in the work directory, so that protected paths such as `SystemKey`
//!    cannot cause failures in later rounds. Your own exclude file is never
//!    modified. `ENOENT` errors are only reported, in `scan-report.txt`. It writes
//!    the firmlinks it found there too, and warns at the start if top-level entries
//!    are firmlinks.
//! 2. **Baseline.** It runs your mtree command with nothing excluded (beyond the
//!    exclude file). This run must fail, otherwise there is nothing to bisect.
//! 3. **Reduce.** It narrows the top-level entries down to a minimal set that still
//!    fails, together with the entries you give with `-k`. It uses delta debugging
//!    (ddmin), so it also finds failures that need several entries *together*.
//! 4. **Refine.** It repeats the reduction inside each remaining directory, and so
//!    on downwards, until only files remain (or directories that fail even when
//!    empty).
//!
//! # Usage
//!
//! Run the program with the same privileges as mtree. Give it the mtree command line
//! you normally use after `--`, but without `-p` and `-X`, which are added for every
//! round. Run `sudo` on `mtree-bisect` itself, and do not put `sudo` in the command.
//!
//! ```zsh
//! sudo target/release/mtree-bisect \
//!   -p /System/Volumes/Data/ \
//!   -X my_excl_Macintosh_HD_Data.txt \
//!   -w bisect_work \
//!   -k ./sw \
//!   -- mtree -c -x -K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type
//! ```
//!
//! - `-p root` is the tree to walk.
//! - `-X file` is your existing exclude file, for example the extended copy made with
//!   `mtree-exclude-disallowed-files`. It is never modified.
//! - `-w dir` is the work directory, created if needed. It holds all state.
//! - `-k entry` is a top-level entry that stays in every round, here the directory
//!   that mtree complained about. It may be given several times, and may be written
//!   `sw` or `./sw`. Only top-level entries are accepted; the entry must exist under
//!   `-p` and must not be excluded by your exclude file.
//! - `-m text` (optional) counts a round as failing only if its stderr contains
//!   `text`. Use it if different failures can occur and you only care about one.
//! - Everything after `--` is the mtree command. Its standard output is discarded.
//!
//! Use the same keywords as in the run that fails. If the failure does not depend on
//! the checksums, a cheaper set of keywords makes every round much faster.
//!
//! A round counts as failing if the command exits with a non-zero status or writes
//! anything at all to stderr. If a failing round prints a different first error line
//! than the baseline run did, a `NOTE` is printed: you may be chasing a second,
//! unrelated problem.
//!
//! Progress goes to stderr, with the time since the start in brackets (paths
//! illustrative):
//!
//! ```text
//! [0:12:31] round 7 running  top: ./dir1 ./dir2 ./sw
//! [1:07:40] round 7 -> FAIL after 0:55:09: mtree: sw: No such file or directory
//! [1:07:40] cached FAIL  top: ./dir1 ./dir2 ./sw
//! ```
//!
//! The result is printed to stdout at the end:
//!
//! ```text
//! ==== result ====
//! kept in every round: ./sw
//! needed together with the kept entries:
//!   ./dir1/sub/file1
//!   ./dir2/file2
//! failure: mtree: sw: No such file or directory
//! exclude file reproducing it: bisect_work/minimal.exclude
//! rounds: 26 run, 16 answered from earlier results, 5:42:10 elapsed
//! ```
//!
//! Every path in the list is needed as far as the search could tell: with any one of
//! them excluded, the failure went away. A listed *directory* means that mtree fails
//! even when that directory is empty (or is a mount point, or cannot be listed). The
//! final selection is run once more as a check; if it does not fail the second time,
//! a warning says the failure may be flaky.
//!
//! # Using the result
//!
//! `bisect_work/minimal.exclude` is a complete exclude file that excludes everything
//! except the kept entries and the paths in the result. Running mtree with it
//! reproduces the failure after walking only that small part of the tree, which
//! makes it a fast way to experiment, to look at the problem with `fs_usage`, or to
//! report it:
//!
//! ```zsh
//! sudo mtree -c -x -X bisect_work/minimal.exclude -p /System/Volumes/Data/ > /dev/null
//! ```
//!
//! # Resuming and finding a second culprit
//!
//! Every finished round is appended to `results.tsv` in the work directory, and the
//! search is deterministic. If the program is interrupted, run exactly the same
//! command again: finished rounds are answered from `results.tsv` without running
//! mtree, and the search carries on where it stopped (a round that was interrupted
//! is simply run again). The scan is not repeated either; delete `scan.done` to make
//! it run again. Results are matched on the tree root, the command line, `-m`, and
//! the exact list of paths excluded, so changing any of those makes earlier results
//! unusable and rounds are run afresh. Changing `-X` after the first run has no
//! effect, because the working copy is not refreshed.
//!
//! To look for a *second* trigger, append the first culprit to
//! `bisect_work/base-exclude.txt` and run the same command again with the same `-w`.
//! If nothing else triggers the failure, it stops with "the baseline run … does not
//! fail, so there is nothing to bisect". That reads like an error but is the good
//! outcome.
//!
//! | File in the work directory | Contents |
//! | --- | --- |
//! | `base-exclude.txt` | working copy of your exclude file, extended by the scan |
//! | `scan.done` | marker that the scan completed |
//! | `scan-report.txt` | every error the scan met (including `ENOENT`), and the firmlinks found |
//! | `results.tsv` | one line per round: key, `FAIL` or `pass`, seconds, first line of stderr |
//! | `round-NNNN.exclude` | the exclude file that round used |
//! | `round-NNNN.stderr` | everything the command wrote to stderr in that round |
//! | `minimal.exclude` | exclude file that reproduces the failure with the fewest paths |
//!
//! # Notes
//!
//! - You do not need to run `mtree-exclude-disallowed-files` first, because the scan
//!   is the same, but it records the paths it finds only in `base-exclude.txt`. Run
//!   `mtree-exclude-disallowed-files` too if you want them in your own exclude file.
//! - The first rounds, which walk large parts of the tree, are the slowest. Expect on
//!   the order of a dozen rounds or more, and more again when the search has to go
//!   down into directories.
//! - The search needs the failure to be repeatable. A failure that comes and goes, or
//!   a volume that changes a lot while the search runs, can lead it to the wrong
//!   place. Pick a quiet moment.
//! - If the baseline run does not fail, the program stops with an error and nothing
//!   is bisected. Look at `round-*.stderr` in the work directory to see what the run
//!   printed, and make sure the command after `--` is the one that fails for you.
//! - Directories that are mount points are not descended into, as with `mtree -x`.
//! - Only one round runs at a time.
//!
//! # Exit status
//!
//! 0 when the search finishes, 1 on an error (including a baseline that does not
//! fail), and 2 for bad arguments.

// NOTE: `duckdb_mtree` is the library crate name; change it if yours differs.
use duckdb_mtree::disallowed::{
    DirChild, Disposition, ExcludeFile, ROOT_REL, Scanner, ddmin, escape_pattern, list_children,
    lossy, normalize_rel, rel_to_path, root_dev,
};
use duckdb_mtree::firmlinks::{dotdot_escapes, firmlink_on_path};
use std::collections::HashMap;
use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: mtree-bisect -p <root> -X <exclude-file> -w <workdir> [-k <entry>]... [-m <text>] -- <command...>

  -p root     tree to walk, e.g. /System/Volumes/Data
  -X file     your existing mtree exclude file (never modified; a working copy is
              made in workdir and extended by the scan)
  -w dir      working directory: state, per-round exclude files and stderr logs.
              Re-run with identical arguments to resume.
  -k entry    top-level entry that stays in every round, e.g. ./sw (repeatable)
  -m text     count a round as failing only if its stderr contains <text>
  command     the mtree command line WITHOUT -p and -X. The bisector appends
              \"-X <round file> -p <root>\". stdout is discarded.

A round fails if the command exits non-zero or writes anything to stderr.
Run the bisector itself under sudo rather than putting sudo in the command.";

type BoxResult<T> = Result<T, Box<dyn Error>>;

struct Config {
    root: PathBuf,
    base_exclude: PathBuf,
    work: PathBuf,
    keep: Vec<Vec<u8>>,
    needle: Option<String>,
    command: Vec<OsString>,
}

fn parse_args() -> Result<Option<Config>, String> {
    let (mut root, mut base, mut work) = (None, None, None);
    let mut keep: Vec<Vec<u8>> = Vec::new();
    let mut needle = None;
    let mut command: Vec<OsString> = Vec::new();

    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        match a.to_str() {
            Some("--") => {
                command = it.by_ref().collect();
                break;
            }
            Some("-p") => root = Some(PathBuf::from(it.next().ok_or("-p needs an argument")?)),
            Some("-X") => base = Some(PathBuf::from(it.next().ok_or("-X needs an argument")?)),
            Some("-w") => work = Some(PathBuf::from(it.next().ok_or("-w needs an argument")?)),
            Some("-k") => {
                let v = it.next().ok_or("-k needs an argument")?;
                let rel =
                    normalize_rel(&v).ok_or_else(|| format!("bad -k entry {}", v.display()))?;
                if rel[2..].contains(&b'/') {
                    return Err(format!(
                        "-k entry {} must be a top-level entry",
                        v.display()
                    ));
                }
                keep.push(rel);
            }
            Some("-m") => {
                needle = Some(
                    it.next()
                        .ok_or("-m needs an argument")?
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(None);
            }
            _ => return Err(format!("unknown argument {}", a.display())),
        }
    }
    if command.is_empty() {
        return Err("missing command after --".into());
    }
    match (root, base, work) {
        (Some(root), Some(base_exclude), Some(work)) => Ok(Some(Config {
            root,
            base_exclude,
            work,
            keep,
            needle,
            command,
        })),
        _ => Err("-p, -X and -w are all required".into()),
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

const FNV_PRIME: u64 = 0x0100_0000_01b3;

fn fnv1a(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

/// 128-bit key (two FNV-1a runs with different offsets). Stable across Rust
/// versions, unlike `DefaultHasher`, which matters for resuming.
fn key_of(seed: &[u8], lines: &[Vec<u8>]) -> String {
    let (mut a, mut b) = (0xcbf2_9ce4_8422_2325_u64, 0x8422_2325_cbf2_9ce4_u64);
    a = fnv1a(a, seed);
    b = fnv1a(b, seed);
    for l in lines {
        a = fnv1a(fnv1a(a, l), b"\n");
        b = fnv1a(fnv1a(b, l), b"\n");
    }
    format!("{a:016x}{b:016x}")
}

fn fmt_elapsed(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

fn summarize(names: &[String]) -> String {
    const SHOW: usize = 8;
    if names.is_empty() {
        return "-".into();
    }
    if names.len() <= SHOW {
        return names.join(" ");
    }
    format!("{} (+{} more)", names[..SHOW].join(" "), names.len() - SHOW)
}

fn sanitize(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Outcome {
    failed: bool,
    first_line: String,
}

/// One directory whose children are being included or excluded.
struct Level {
    dir: Vec<u8>,
    all: Vec<DirChild>,
    included: Vec<bool>,
}

struct Bisector {
    cfg: Config,
    root_dev: u64,
    base: ExcludeFile,
    /// `levels[0]` is the root; later levels are directories that were expanded
    /// during refinement. Earlier levels never change once a later one exists.
    levels: Vec<Level>,
    keep_idx: Vec<usize>,
    cache: HashMap<String, Outcome>,
    results: File,
    seed: Vec<u8>,
    started: Instant,
    ran: u32,
    cached: u32,
    baseline: Option<String>,
    last: Option<Outcome>,
    culprits: Vec<Vec<u8>>,
}

impl Bisector {
    fn new(cfg: Config, base_path: &Path) -> BoxResult<Self> {
        let base = ExcludeFile::load(base_path)?;
        let dev = root_dev(&cfg.root)?;

        let top: Vec<DirChild> = list_children(&cfg.root, ROOT_REL, dev)?
            .into_iter()
            .filter(|c| !is_excluded(&base, &c.rel))
            .collect();
        let mut keep_idx = Vec::new();
        for k in &cfg.keep {
            match top.iter().position(|c| &c.rel == k) {
                Some(i) => keep_idx.push(i),
                None => {
                    return Err(format!(
                        "-k entry {} is not a top-level entry of {} (or is excluded)",
                        lossy(k),
                        cfg.root.display()
                    )
                    .into());
                }
            }
        }
        let n = top.len();
        let levels = vec![Level {
            dir: ROOT_REL.to_vec(),
            all: top,
            included: vec![true; n],
        }];

        // Results of earlier runs.
        let rpath = cfg.work.join("results.tsv");
        let mut cache = HashMap::new();
        if let Ok(f) = File::open(&rpath) {
            for line in BufReader::new(f).lines() {
                let line = line?;
                let mut p = line.splitn(4, '\t');
                if let (Some(k), Some(v), Some(_secs), Some(l)) =
                    (p.next(), p.next(), p.next(), p.next())
                {
                    cache.insert(
                        k.to_string(),
                        Outcome {
                            failed: v == "FAIL",
                            first_line: l.to_string(),
                        },
                    );
                }
            }
        }
        let results = OpenOptions::new().create(true).append(true).open(&rpath)?;

        // Anything that changes what a round means must change the cache keys.
        let mut seed = cfg.root.as_os_str().as_encoded_bytes().to_vec();
        seed.push(0);
        seed.extend_from_slice(cfg.needle.as_deref().unwrap_or("").as_bytes());
        for a in &cfg.command {
            seed.push(0);
            seed.extend_from_slice(a.as_encoded_bytes());
        }

        Ok(Self {
            cfg,
            root_dev: dev,
            base,
            levels,
            keep_idx,
            cache,
            results,
            seed,
            started: Instant::now(),
            ran: 0,
            cached: 0,
            baseline: None,
            last: None,
            culprits: Vec::new(),
        })
    }

    fn stamp(&self) -> String {
        fmt_elapsed(self.started.elapsed())
    }

    /// The top-level entries that are firmlinks: directories that `..` does
    /// not lead back out of to the root.
    fn top_level_firmlinks(&self) -> Vec<Vec<u8>> {
        self.levels[0]
            .all
            .iter()
            .filter(|c| c.expandable())
            .filter(|c| {
                dotdot_escapes(&rel_to_path(&self.cfg.root, &c.rel), &self.cfg.root)
                    .unwrap_or(false)
            })
            .map(|c| c.rel.clone())
            .collect()
    }

    /// Everything that must be excluded for the current selection.
    fn exclusion_lines(&self) -> Vec<Vec<u8>> {
        let mut v: Vec<Vec<u8>> = self.base.patterns().to_vec();
        for lvl in &self.levels {
            for (c, &inc) in lvl.all.iter().zip(&lvl.included) {
                if !inc {
                    v.push(escape_pattern(&c.rel));
                }
            }
        }
        v.sort();
        v.dedup();
        v
    }

    fn describe_spec(&self) -> String {
        let mut parts = Vec::new();
        for (i, lvl) in self.levels.iter().enumerate() {
            let inc: Vec<String> = lvl
                .all
                .iter()
                .zip(&lvl.included)
                .filter(|&(_, &b)| b)
                .map(|(c, _)| lossy(&c.rel))
                .collect();
            let label = if i == 0 {
                "top".to_string()
            } else {
                lossy(&lvl.dir)
            };
            parts.push(format!("{label}: {}", summarize(&inc)));
        }
        parts.join(" | ")
    }

    /// Run mtree over the current selection, or reuse an earlier answer for the
    /// same selection. True means it still fails.
    fn test(&mut self) -> io::Result<bool> {
        self.round(false)
    }

    /// Run mtree over the current selection even if an answer is already known.
    /// Used to check that the final result really does fail again.
    fn retest(&mut self) -> io::Result<bool> {
        self.round(true)
    }

    fn round(&mut self, force: bool) -> io::Result<bool> {
        let lines = self.exclusion_lines();
        let key = key_of(&self.seed, &lines);
        let desc = self.describe_spec();

        if !force && let Some(o) = self.cache.get(&key).cloned() {
            self.cached += 1;
            eprintln!(
                "[{}] cached {}  {desc}",
                self.stamp(),
                if o.failed { "FAIL" } else { "pass" }
            );
            let failed = o.failed;
            self.last = Some(o);
            return Ok(failed);
        }

        let n = self.cache.len() + 1;
        let exclude_path = self.cfg.work.join(format!("round-{n:04}.exclude"));
        let stderr_path = self.cfg.work.join(format!("round-{n:04}.stderr"));
        let mut text = Vec::new();
        for l in &lines {
            text.extend_from_slice(l);
            text.push(b'\n');
        }
        fs::write(&exclude_path, &text)?;

        eprintln!("[{}] round {n} running  {desc}", self.stamp());
        let t0 = Instant::now();
        let out = Command::new(&self.cfg.command[0])
            .args(&self.cfg.command[1..])
            .arg("-X")
            .arg(&exclude_path)
            .arg("-p")
            .arg(&self.cfg.root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .output()?;
        fs::write(&stderr_path, &out.stderr)?;

        let stderr_text = String::from_utf8_lossy(&out.stderr).into_owned();
        let mut failed = !out.status.success() || !out.stderr.is_empty();
        if let Some(needle) = &self.cfg.needle {
            failed = failed && stderr_text.contains(needle.as_str());
        }
        let first_line = stderr_text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map_or_else(|| out.status.to_string(), sanitize);

        eprintln!(
            "[{}] round {n} -> {} after {}: {first_line}",
            self.stamp(),
            if failed { "FAIL" } else { "pass" },
            fmt_elapsed(t0.elapsed())
        );
        if failed
            && let Some(b) = &self.baseline
            && *b != first_line
        {
            eprintln!("    NOTE: differs from the baseline failure: {b}");
        }

        let o = Outcome { failed, first_line };
        writeln!(
            self.results,
            "{key}\t{}\t{:.1}\t{}",
            if failed { "FAIL" } else { "pass" },
            t0.elapsed().as_secs_f64(),
            o.first_line
        )?;
        self.results.flush()?;
        self.cache.insert(key, o.clone());
        self.ran += 1;
        self.last = Some(o);
        Ok(failed)
    }

    /// ddmin over the entries of one level; `always` stay included. Leaves the
    /// level set to `always` + the minimal set and returns the minimal set.
    fn reduce_level(&mut self, li: usize, always: &[usize]) -> io::Result<Vec<usize>> {
        let items: Vec<usize> = (0..self.levels[li].all.len())
            .filter(|i| !always.contains(i))
            .collect();
        let minimal = ddmin(&items, &mut |subset: &[usize]| -> io::Result<bool> {
            let lvl = &mut self.levels[li];
            lvl.included.iter_mut().for_each(|b| *b = false);
            for &i in always.iter().chain(subset) {
                lvl.included[i] = true;
            }
            self.test()
        })?;
        let lvl = &mut self.levels[li];
        lvl.included.iter_mut().for_each(|b| *b = false);
        for &i in always.iter().chain(&minimal) {
            lvl.included[i] = true;
        }
        Ok(minimal)
    }

    /// For every directory still included at `levels[li]`, look at its children.
    fn refine(&mut self, li: usize) -> io::Result<()> {
        let entries: Vec<usize> = self.levels[li]
            .included
            .iter()
            .enumerate()
            .filter(|&(i, &inc)| inc && !(li == 0 && self.keep_idx.contains(&i)))
            .map(|(i, _)| i)
            .collect();

        for idx in entries {
            let child = self.levels[li].all[idx].clone();
            if !child.expandable() {
                eprintln!("    culprit (file or mount point): {}", lossy(&child.rel));
                self.culprits.push(child.rel);
                continue;
            }
            let kids: Vec<DirChild> = match list_children(&self.cfg.root, &child.rel, self.root_dev)
            {
                Ok(k) => k
                    .into_iter()
                    .filter(|c| !is_excluded(&self.base, &c.rel))
                    .collect(),
                Err(e) => {
                    eprintln!("    cannot list {}: {e}; stopping here", lossy(&child.rel));
                    self.culprits.push(child.rel);
                    continue;
                }
            };
            if kids.is_empty() {
                eprintln!("    culprit (empty directory): {}", lossy(&child.rel));
                self.culprits.push(child.rel);
                continue;
            }

            eprintln!(
                "  descending into {} ({} entries)",
                lossy(&child.rel),
                kids.len()
            );
            let n = kids.len();
            self.levels.push(Level {
                dir: child.rel.clone(),
                all: kids,
                included: vec![false; n],
            });
            let nl = self.levels.len() - 1;

            if self.test()? {
                eprintln!(
                    "    culprit (fails even with all of its children excluded): {}",
                    lossy(&child.rel)
                );
                self.culprits.push(child.rel);
                continue;
            }
            self.levels[nl].included.iter_mut().for_each(|b| *b = true);
            self.reduce_level(nl, &[])?;
            self.refine(nl)?;
        }
        Ok(())
    }
}

fn is_excluded(base: &ExcludeFile, rel: &[u8]) -> bool {
    let name = rel.rsplit(|&b| b == b'/').next().unwrap_or(rel);
    base.is_excluded(rel, name)
}

// ---------------------------------------------------------------------------
// Phases
// ---------------------------------------------------------------------------

/// Copy the exclude file and extend the copy with everything unreadable.
fn ensure_scan(cfg: &Config) -> BoxResult<PathBuf> {
    fs::create_dir_all(&cfg.work)?;
    let copy = cfg.work.join("base-exclude.txt");
    if !copy.exists() {
        fs::copy(&cfg.base_exclude, &copy)?;
    }
    let done = cfg.work.join("scan.done");
    if done.exists() {
        eprintln!(
            "scan already completed (delete {} to redo it)",
            done.display()
        );
        return Ok(copy);
    }

    eprintln!(
        "scanning {} (reading one byte of every file)...",
        cfg.root.display()
    );
    let mut report = OpenOptions::new()
        .create(true)
        .append(true)
        .open(cfg.work.join("scan-report.txt"))?;
    let mut scanner = Scanner::new(&cfg.root, ExcludeFile::load(&copy)?)?;
    let mut write_err: Option<io::Error> = None;
    scanner.scan(&mut |issue| {
        eprintln!("  {issue}");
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
    })?;
    if let Some(e) = write_err {
        return Err(e.into());
    }
    eprintln!("scan done: {}", scanner.stats);
    for d in &scanner.firmlink_dirs {
        if let Err(e) = writeln!(
            report,
            "firmlink\tstat\t{}\t-\t\"..\" does not lead back to the parent",
            lossy(d)
        ) {
            return Err(e.into());
        }
    }
    if !scanner.firmlink_dirs.is_empty() {
        eprintln!(
            "  note: {} firmlinks found (listed in {})",
            scanner.firmlink_dirs.len(),
            cfg.work.join("scan-report.txt").display()
        );
    }
    if scanner.stats.report_only > 0 {
        eprintln!(
            "  note: {} ENOENT error(s) were only reported; see {}",
            scanner.stats.report_only,
            cfg.work.join("scan-report.txt").display()
        );
    }
    fs::write(&done, b"")?;
    Ok(copy)
}

/// Print the outcome of a finished search.
fn print_result(b: &Bisector, still_fails: bool, minimal_path: &Path) {
    println!("\n==== result ====");
    if !still_fails {
        println!(
            "WARNING: the final selection did not fail when re-run; the failure may be flaky."
        );
    }
    if !b.cfg.keep.is_empty() {
        println!(
            "kept in every round: {}",
            b.cfg
                .keep
                .iter()
                .map(|k| lossy(k))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    if b.culprits.is_empty() {
        println!("no other entries are needed: the failure occurs with only the kept entries.");
    } else {
        println!("needed together with the kept entries:");
        let mut any_firmlink = false;
        for c in &b.culprits {
            match firmlink_on_path(&b.cfg.root, c) {
                Some(f) if f == *c => {
                    any_firmlink = true;
                    println!("  {}  (a firmlink)", lossy(c));
                }
                Some(f) => {
                    any_firmlink = true;
                    println!("  {}  (inside the firmlink {})", lossy(c), lossy(&f));
                }
                None => println!("  {}", lossy(c)),
            }
        }
        if any_firmlink {
            println!(
                "A firmlink is a directory that \"..\" does not lead back out of. mtree looks \
                 up the names it visits after leaving one in the wrong directory, which \
                 fits this failure. See \"Firmlinks\" in the README."
            );
        }
    }
    println!(
        "failure: {}",
        b.last.as_ref().map_or("", |o| o.first_line.as_str())
    );
    println!("exclude file reproducing it: {}", minimal_path.display());
    println!(
        "rounds: {} run, {} answered from earlier results, {} elapsed",
        b.ran,
        b.cached,
        b.stamp()
    );
}

fn run(cfg: Config) -> BoxResult<()> {
    let base_path = ensure_scan(&cfg)?;
    let mut b = Bisector::new(cfg, &base_path)?;
    let top_n = b.levels[0].all.len();
    eprintln!(
        "\n{} top-level entries to consider (after exclusions); {} kept in every round",
        top_n,
        b.keep_idx.len()
    );
    let firmlinks = b.top_level_firmlinks();
    if !firmlinks.is_empty() {
        eprintln!(
            "note: {} top-level entries are firmlinks, directories that \"..\" does not lead \
             back out of: {}\n      After mtree has walked one, it looks up the names it \
             visits next in the wrong directory.\n      That alone can make an unrelated \
             entry fail. See \"Firmlinks\" in the README.",
            firmlinks.len(),
            summarize(&firmlinks.iter().map(|f| lossy(f)).collect::<Vec<_>>())
        );
    }

    eprintln!("\n== baseline ==");
    if !b.test()? {
        return Err(
            "the baseline run (nothing but the exclude file excluded) does not fail, \
             so there is nothing to bisect. If it printed something unexpected, \
             check <workdir>/round-*.stderr"
                .into(),
        );
    }
    b.baseline = b.last.as_ref().map(|o| o.first_line.clone());
    eprintln!("baseline failure: {}", b.baseline.as_deref().unwrap_or(""));

    eprintln!("\n== reducing top-level entries ==");
    let keep = b.keep_idx.clone();
    let minimal = b.reduce_level(0, &keep)?;
    eprintln!(
        "top level reduced to: {}",
        summarize(
            &minimal
                .iter()
                .map(|&i| lossy(&b.levels[0].all[i].rel))
                .collect::<Vec<_>>()
        )
    );

    eprintln!("\n== refining into directories ==");
    b.refine(0)?;

    eprintln!("\n== verifying the final selection ==");
    let still_fails = b.retest()?;

    let minimal_path = b.cfg.work.join("minimal.exclude");
    let mut text = Vec::new();
    for l in b.exclusion_lines() {
        text.extend_from_slice(&l);
        text.push(b'\n');
    }
    fs::write(&minimal_path, &text)?;

    print_result(&b, still_fails, &minimal_path);
    Ok(())
}

fn main() -> ExitCode {
    let cfg = match parse_args() {
        Ok(Some(c)) => c,
        Ok(None) => return ExitCode::SUCCESS,
        Err(m) => {
            eprintln!("mtree-bisect: {m}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(cfg) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mtree-bisect: {e}");
            ExitCode::from(1)
        }
    }
}
