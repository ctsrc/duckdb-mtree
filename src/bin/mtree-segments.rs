//! `mtree-segments` makes a correct mtree report of a volume that has firmlinks,
//! such as the macOS data volume, by never letting mtree walk one.
//!
//! # The problem
//!
//! On macOS Catalina and later, many directories of the data volume are
//! *firmlinks*: the system shows each of them in two places at once, for example
//! `/Applications` and `/System/Volumes/Data/Applications`. The list is in
//! `/usr/share/firmlinks`. Stepping out of a firmlink with `..` does not lead back
//! to the directory it was entered from; for `/System/Volumes/Data/Applications` it
//! leads to `/`. mtree walks a tree using relative names, and appears to step back
//! out of each directory with `..`. After it has left a firmlink, the names it
//! visits next are looked up in the wrong directory. With `-x` in use, this was
//! seen on macOS Catalina 10.15.8:
//!
//! - A name that exists only on the data volume fails to resolve. With
//!   `/System/Volumes/Data/sw`, mtree stopped with
//!   `mtree: sw: No such file or directory`, although `sw` is there. The failure
//!   happened whenever mtree had walked `Applications` before `sw`.
//! - A name that exists in both places silently describes the wrong one. A report
//!   of `/System/Volumes/Data` contained `./usr/standalone/i386/SecureBoot.bundle`,
//!   which is on the read-only system volume; the data volume's `usr` holds only
//!   `libexec`, `local` and `share`. In that report 473,941 of 710,800 entries were
//!   under `System`, which on the data volume holds only `Library`.
//!
//! So a report of `/System/Volumes/Data` made with a plain `mtree -p` is not to be
//! trusted, whether or not mtree reported an error.
//! `duckdb-mtree check` recognises such a report.
//!
//! # What it does
//!
//! Inside a tree that starts at a firmlink, `..` never leaves the firmlink, so
//! mtree is not thrown off. The volume is therefore split into *segments*:
//!
//! - `main`: the root of the volume, with every firmlink excluded;
//! - one segment for every firmlink, walked with `-p <volume>/<firmlink>`;
//! - a firmlink inside a firmlink is excluded from the one it is in, and is a
//!   segment in its turn.
//!
//! The firmlinks are found with a test that does not rely on the list: a directory
//! is a firmlink if `..` from it does not lead to the directory that contains it.
//! The result is compared with `/usr/share/firmlinks` and the differences are
//! printed. The steps are:
//!
//! 1. **Scan.** Every segment is walked like `mtree-exclude-disallowed-files`
//!    does: one byte of every regular file is read, no file-system boundary is
//!    crossed, and every path that cannot be read goes into the segment's own
//!    exclude file. A firmlink is noted and not entered. Your exclude file is only
//!    read; its patterns are translated for each segment (see below).
//! 2. **Run.** mtree is run over the main segment, then over every firmlink, with
//!    the command you give. Standard output becomes the segment's report.
//! 3. **Verify.** The first entry of each report is the directory mtree started in,
//!    `.`. Its inode must be the inode that `stat` shows for the firmlink; if not,
//!    mtree did not start where it was told to. The report of the main segment is
//!    also run through `duckdb-mtree check`, and has to be `OK`.
//! 4. **Combine.** `import.sh` and `combine.sql` are written, see below.
//!
//! # Usage
//!
//! ```text
//! mtree-segments -p <root> -X <exclude-file> -w <workdir> [--plan-only] -- <command...>
//! ```
//!
//! Build first, then run the program with the same privileges as mtree. Do not put
//! `sudo` in the command after `--`, and do not put `-p` or `-X` there either; they
//! are added for every segment.
//!
//! ```zsh
//! cp mtree_excl_macOS_Catalina_Macintosh_HD_Data.txt my_excl_Data.txt
//! sudo target/release/mtree-segments \
//!   -p /System/Volumes/Data/ \
//!   -X my_excl_Data.txt \
//!   -w segments_work \
//!   -- mtree -c -x -K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type
//! ```
//!
//! - `-p root` is the volume.
//! - `-X file` is your exclude file, for example a copy of the sample one. It is
//!   never modified.
//! - `-w dir` is the work directory, which holds everything and lets the program
//!   resume.
//! - `--plan-only` stops after the scan and shows the segments.
//! - Ask mtree for `inode`, or the reports cannot be verified.
//! - A run counts as failed if mtree exits with an error or writes anything to
//!   stderr.
//!
//! Progress goes to stderr. From a run over a Catalina data volume (long names
//! shortened with `...`):
//!
//! ```text
//! the firmlinks found match /usr/share/firmlinks
//!
//! 18 segments:
//!   main                      .   (leaves out ./Applications, ./Library, ./Users, ...)
//!   seg-Applications          ./Applications
//!   seg-Library               ./Library
//!   seg-System%2FLibrary%2FAssets  ./System/Library/Assets
//!   ...
//!   seg-usr%2Flocal           ./usr/local
//!   seg-usr%2Fshare%2Fsnmp    ./usr/share/snmp
//!
//! [0:00:15] 2/18 seg-Applications: done in 0:00:15
//! [0:37:01] 11/18 seg-Users: done in 0:29:42
//! ...
//! verifying:
//!   main                      ok (root inode 1152921500311879682)
//!   seg-Applications          ok (root inode 91788)
//!   ...
//! main report: OK, no firmlink in it (14 entries)
//! ```
//!
//! The scan of that volume took 20 minutes, which is the time of a read of every
//! file, and mtree 39 minutes, most of it in `Users`.
//!
//! # Exit status
//!
//! 0 when everything is done, 1 on an error or when a segment failed, 2 for bad
//! arguments, and 3 when a report did not verify.
//!
//! # Resuming
//!
//! Everything is kept in the work directory, and every step is skipped when it has
//! been done. Run the same command again after an interruption, or after a segment
//! failed: scans that finished are not repeated, and reports that exist are kept. A
//! segment whose run failed has no `report.mtree`, only the mtree errors in its
//! `stderr.txt`. To redo a segment, delete its `report.mtree`; to scan it again as
//! well, delete its `scan.done`. A work directory belongs to one `-p`; the program
//! refuses to use it for another. Finished steps are never checked for staleness:
//! if the volume or the exclude file changed, use a new work directory.
//!
//! The segment `main` is the root. A firmlink `usr/local` is in `seg-usr%2Flocal`:
//! everything but letters, digits and `._-` in the path is written `%XX`.
//!
//! | File in `<work>/segments/<name>/` | Contents |
//! | --- | --- |
//! | `exclude.txt` | your patterns as they apply to the segment, plus the paths the scan found unreadable |
//! | `children.txt` | the firmlinks directly inside the segment |
//! | `scan-report.txt` | every error the scan met, including `ENOENT` ones |
//! | `scan.done` | marker that the scan finished, with what it counted |
//! | `run-exclude.txt` | `exclude.txt` plus the firmlinks inside; what mtree is given |
//! | `report.mtree` | the finished report |
//! | `stderr.txt` | what mtree wrote to stderr |
//!
//! # Your exclude file in a segment
//!
//! mtree matches a pattern that contains a `/` against the path relative to the
//! directory it starts in, and any other pattern against the name alone. A segment
//! starts somewhere else, so the program rewrites the patterns for it:
//!
//! - a pattern without `/`, such as `.DS_Store`, is used unchanged;
//! - a pattern with `/` is used in the segment it points into, relative to that
//!   segment: in `seg-private`, `./private/var/db/SystemKey` becomes
//!   `./var/db/SystemKey`. Wildcards in the first components work, one component at
//!   a time;
//! - other patterns are left out of the segment.
//!
//! A firmlink that your exclude file excludes is not a segment: it is not walked.
//!
//! # Putting the segments together
//!
//! Two files are written to the work directory, last, after every segment has been
//! run.
//!
//! `import.sh` imports each report into its own database with `duckdb-mtree`; an
//! existing database of the same name is replaced. Run it as the user who will use
//! the databases: if you ran `mtree-segments` with `sudo`, the work directory is
//! owned by root, so give it back first with
//! `sudo chown -R "$(id -u):$(id -g)" segments_work`. Each import leaves its
//! staging file, `<segment>_staged.parquet`, next to the database in
//! `segments_work/db/`; delete them if you do not need them.
//!
//! ```zsh
//! sh segments_work/import.sh
//! ```
//!
//! A segment's database holds paths relative to the segment: its own root is `.`,
//! which is the firmlink itself, with mode, times and inode as the segment's mtree
//! saw them. It can be exported on its own with `duckdb-mtree export`.
//!
//! `combine.sql` attaches the databases, read-only, and defines the view
//! `mtree_all` over all of them, with the column `segment` and the path of the whole
//! volume in `path` (the segment's root `.` becomes, for example,
//! `./Applications`):
//!
//! ```zsh
//! duckdb -init segments_work/combine.sql
//! ```
//!
//! ```sql
//! SELECT segment, count(*) FROM mtree_all GROUP BY segment ORDER BY 2 DESC;
//! ```
//!
//! The view has the entries only. A segment's database also has rows without a
//! path, one for every `..` line that closes a directory, which are there so that
//! the report can be exported again; `duckdb-mtree` counts them in "loaded N
//! entries". They are left out of the view, so `count(*)` over it is smaller than
//! the sum of those numbers by the number of directories.
//!
//! `source_line` is the line in the segment's own report, so it is only unique
//! together with `segment`. The view exists only in the session that read the file,
//! because a stored view could not find the attached databases again.
//!
//! # Limits
//!
//! - The scan reads a byte of every file, so a full run costs the time of that read
//!   plus the mtree runs. It runs once; a finished scan is not repeated.
//! - A directory that cannot be tested for `..` counts as an ordinary directory (the
//!   scan's summary says how many). If that hides a firmlink, mtree meets it inside
//!   a segment.
//! - Segments run one after another.
//! - A firmlink whose path is not valid UTF-8 makes `combine.sql` fail; such a path
//!   does not occur in the real list.
//! - Reading a byte of a file that is stored only in iCloud may make macOS download
//!   it first.

use anyhow::Result;
use duckdb_mtree::disallowed::lossy;
use duckdb_mtree::firmlinks::{
    DATA_VOLUME_ROOT, SYSTEM_FIRMLINKS_FILE, Verdict, check, dotdot_differs, load_firmlinks_file,
    reconcile,
};
use duckdb_mtree::parse_lenient;
use duckdb_mtree::segments::{
    Config, RunOutcome, Segment, Verification, combine_sql, import_script, join_rel, run_segment,
    scan_segments, verify_segment,
};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const NAME: &str = "mtree-segments";

const USAGE: &str =
    "usage: mtree-segments -p <root> -X <exclude-file> -w <workdir> [--plan-only] -- <command...>

  -p root       the volume, e.g. /System/Volumes/Data/
  -X file       your mtree exclude file (only read; patterns are relative to root)
  -w dir        work directory: all state, reports and exclude files.
                Run again with identical arguments to resume.
  --plan-only   scan and list the segments, but do not run mtree
  command       the mtree command line WITHOUT -p and -X, e.g.
                  mtree -c -x -K cksum,gname,...,inode,...,type
                -X <exclude file of the segment> -p <segment> is added for
                every segment, and standard output becomes that segment's report.
                A run fails if the command exits non-zero or writes to stderr.

Run it under sudo, like mtree, and do not put sudo in the command. Ask mtree for
the `inode` keyword: the reports are verified with it.

Exit status: 0 done, 1 error or a segment that failed, 2 bad arguments, 3 a
report that did not verify.";

fn parse_args() -> Result<Option<(Config, bool)>, String> {
    let (mut root, mut excl, mut work) = (None, None, None);
    let mut plan_only = false;
    let mut command: Vec<OsString> = Vec::new();
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        match a.to_str() {
            Some("--") => {
                command = it.by_ref().collect();
                break;
            }
            Some("-p") => root = Some(PathBuf::from(it.next().ok_or("-p needs an argument")?)),
            Some("-X") => excl = Some(PathBuf::from(it.next().ok_or("-X needs an argument")?)),
            Some("-w") => work = Some(PathBuf::from(it.next().ok_or("-w needs an argument")?)),
            Some("--plan-only") => plan_only = true,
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
    match (root, excl, work) {
        (Some(root), Some(user_exclude), Some(work)) => Ok(Some((
            Config {
                root,
                user_exclude,
                work,
                command,
            },
            plan_only,
        ))),
        _ => Err("-p, -X and -w are all required".into()),
    }
}

fn fmt_elapsed(d: std::time::Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// For the data volume: compare the firmlinks found with the system's list.
fn compare_with_system_list(root: &Path, segments: &[Segment]) {
    if !fs::canonicalize(root).is_ok_and(|p| p == Path::new(DATA_VOLUME_ROOT)) {
        return;
    }
    let Ok(listed) = load_firmlinks_file(Path::new(SYSTEM_FIRMLINKS_FILE)) else {
        eprintln!(
            "note: {SYSTEM_FIRMLINKS_FILE} could not be read, so the firmlinks found are not compared with it"
        );
        return;
    };
    let found: Vec<Vec<u8>> = segments
        .iter()
        .filter(|s| !s.is_main())
        .map(|s| s.rel.clone())
        .collect();
    let r = reconcile(root, &found, &listed);
    if r.is_exact() {
        eprintln!("the firmlinks found match {SYSTEM_FIRMLINKS_FILE}");
    }
    for d in &r.detected_only {
        eprintln!("found, but not in {SYSTEM_FIRMLINKS_FILE}: {}", lossy(d));
    }
    for d in &r.listed_only {
        eprintln!("in {SYSTEM_FIRMLINKS_FILE}, but not found: {}", lossy(d));
    }
}

fn print_plan(segments: &[Segment]) {
    eprintln!(
        "\n{} segment{}:",
        segments.len(),
        if segments.len() == 1 { "" } else { "s" }
    );
    let width = segments.iter().map(|s| s.name.len()).max().unwrap_or(0);
    for s in segments {
        let inner: Vec<String> = s
            .children
            .iter()
            .map(|c| lossy(&join_rel(&s.rel, c)))
            .collect();
        let note = if inner.is_empty() {
            String::new()
        } else {
            format!("   (leaves out {})", inner.join(", "))
        };
        eprintln!("  {:<width$} {}{note}", s.name, lossy(&s.rel));
    }
    eprintln!();
}

/// Run the firmlink check over the main report and say what it found.
/// Returns false if the report is not clean.
fn check_main_report(seg: &Segment) -> bool {
    let Ok(listed) = load_firmlinks_file(Path::new(SYSTEM_FIRMLINKS_FILE)) else {
        eprintln!(
            "main report: not run through the firmlink check ({SYSTEM_FIRMLINKS_FILE} could not be read)"
        );
        return true;
    };
    let parsed = fs::read(seg.report())
        .map_err(anyhow::Error::from)
        .and_then(|b| parse_lenient(&String::from_utf8(b)?));
    let parsed = match parsed {
        Ok(p) => p,
        Err(e) => {
            eprintln!("main report: could not be read for the firmlink check: {e:#}");
            return false;
        }
    };
    let report = check(&parsed, &listed, false);
    match report.verdict() {
        Verdict::Clean => {
            eprintln!(
                "main report: OK, no firmlink in it ({} entries)",
                report.entries
            );
            true
        }
        Verdict::NotApplicable => {
            eprintln!(
                "main report: not run through the firmlink check, its header does not say {DATA_VOLUME_ROOT}"
            );
            true
        }
        Verdict::PossiblyAffected | Verdict::Wrong => {
            eprintln!("main report: NOT CLEAN\n{report}");
            false
        }
    }
}

fn run() -> Result<ExitCode> {
    let (cfg, plan_only) = match parse_args() {
        Ok(Some(v)) => v,
        Ok(None) => return Ok(ExitCode::SUCCESS),
        Err(m) => {
            eprintln!("{NAME}: {m}\n{USAGE}");
            return Ok(ExitCode::from(2));
        }
    };
    let t0 = Instant::now();
    let stamp = || format!("[{}]", fmt_elapsed(t0.elapsed()));

    eprintln!(
        "scanning {} (reading one byte of every file)...",
        cfg.root.display()
    );
    let segments = scan_segments(&cfg, dotdot_differs, &mut |l| eprintln!("{} {l}", stamp()))?;
    compare_with_system_list(&cfg.root, &segments);
    print_plan(&segments);
    if plan_only {
        return Ok(ExitCode::SUCCESS);
    }

    // Run mtree over every segment. A failed one does not stop the others.
    let mut failed = Vec::new();
    for (i, seg) in segments.iter().enumerate() {
        let n = format!("{}/{}", i + 1, segments.len());
        eprintln!(
            "{} {n} {}: running mtree over {}",
            stamp(),
            seg.name,
            lossy(&seg.rel)
        );
        match run_segment(&cfg, seg)? {
            RunOutcome::Existing => eprintln!("{} {n} {}: report exists, kept", stamp(), seg.name),
            RunOutcome::Made(d) => {
                eprintln!("{} {n} {}: done in {}", stamp(), seg.name, fmt_elapsed(d));
            }
            RunOutcome::Failed(why) => {
                eprintln!("{} {n} {}: FAILED: {why}", stamp(), seg.name);
                failed.push(seg);
            }
        }
    }
    if !failed.is_empty() {
        eprintln!(
            "\n{} segment(s) failed; see stderr.txt in their directories:",
            failed.len()
        );
        for s in &failed {
            eprintln!("  {}", s.dir.join("stderr.txt").display());
        }
        eprintln!("Fix the cause and run the same command again: finished reports are kept.");
        return Ok(ExitCode::from(1));
    }

    // Verify.
    let mut clean = true;
    let width = segments.iter().map(|s| s.name.len()).max().unwrap_or(0);
    eprintln!("\nverifying:");
    for seg in &segments {
        match verify_segment(&cfg, seg)? {
            Verification::Matches(i) => eprintln!("  {:<width$} ok (root inode {i})", seg.name),
            Verification::NoInode => eprintln!(
                "  {:<width$} not verified: no inode in the report (add the inode keyword to -K)",
                seg.name
            ),
            Verification::Differs { report, directory } => {
                clean = false;
                eprintln!(
                    "  {:<width$} WRONG: the report starts at inode {report}, the directory has {directory}",
                    seg.name
                );
            }
            Verification::NoReport => unreachable!("every segment was run"),
        }
    }
    if let Some(main) = segments.iter().find(|s| s.is_main()) {
        clean &= check_main_report(main);
    }

    // Put the segments back together.
    let importer = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("duckdb-mtree")))
        .filter(|p| p.exists())
        .map_or_else(
            || "duckdb-mtree".to_string(),
            |p| p.to_string_lossy().into_owned(),
        );
    let sql = cfg.work.join("combine.sql");
    let sh = cfg.work.join("import.sh");
    fs::write(&sql, combine_sql(&cfg.work, &segments)?)?;
    fs::write(&sh, import_script(&cfg.work, &segments, &importer)?)?;
    eprintln!(
        "\nreports:  {}/segments/*/report.mtree\nnext:     sh {}   (imports every report into {}/db)\n          then in duckdb: .read {}   (defines the view mtree_all)",
        cfg.work.display(),
        sh.display(),
        cfg.work.display(),
        sql.display()
    );
    Ok(if clean {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{NAME}: {e:#}");
            ExitCode::from(1)
        }
    }
}
