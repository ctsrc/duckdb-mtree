//! mtree-segments
//!
//! Makes a correct mtree report of a volume that has firmlinks (the macOS data
//! volume), by never letting mtree walk one:
//!
//! 1. Scan: find the firmlinks. The volume's root is the `main` segment; every
//!    firmlink is a segment of its own, and so is every firmlink inside one.
//!    Like `mtree-exclude-disallowed-files`, the scan reads one byte of every
//!    file and adds what it cannot read to that segment's exclude file.
//! 2. Run: mtree over `main` with the firmlinks excluded, then one mtree per
//!    firmlink with `-p <volume>/<firmlink>`.
//! 3. Verify: each report must start in the directory it should, and the
//!    report of the main segment is run through the firmlink check.
//! 4. Write `combine.sql` (a view over the segments, for the duckdb shell) and
//!    `import.sh`.
//!
//! Everything is kept in the work directory. Run it again with the same
//! arguments to carry on after an interruption or a failed segment.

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
