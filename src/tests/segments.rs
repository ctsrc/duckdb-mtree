//! Tests of the segment logic. The firmlinks of a Mac are replaced by
//! directories whose name starts with `fl_`, and mtree by a shell script that
//! lists the top level of the directory it is given, leaves out what the
//! exclude file names, and logs how it was called.

use crate::disallowed::lossy;
use crate::segments::{
    Config, MAIN, RunOutcome, Segment, Verification, combine_sql, derive_patterns, import_script,
    join_rel, root_inode, run_segment, scan_segments, segment_name, sh_quote, sql_quote,
    verify_segment,
};
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

fn pats(p: &[&str]) -> Vec<Vec<u8>> {
    p.iter().map(|s| s.as_bytes().to_vec()).collect()
}

fn derived(p: &[&str], seg: &str) -> Vec<String> {
    derive_patterns(&pats(p), seg.as_bytes())
        .iter()
        .map(|v| lossy(v))
        .collect()
}

#[test]
fn segment_names_are_distinct_and_safe() {
    assert_eq!(segment_name(b".").unwrap(), MAIN);
    assert_eq!(segment_name(b"./Applications").unwrap(), "seg-Applications");
    assert_eq!(segment_name(b"./usr/local").unwrap(), "seg-usr%2Flocal");
    assert_eq!(segment_name(b"./a b").unwrap(), "seg-a%20b");
    assert_ne!(
        segment_name(b"./usr/local").unwrap(),
        segment_name(b"./usr%2Flocal").unwrap()
    );
    assert!(segment_name(b"usr").is_err());
    assert!(segment_name(&[b"./".as_slice(), &[b'x'; 300]].concat()).is_err());
}

#[test]
fn paths_inside_a_segment_are_joined_to_the_volume() {
    assert_eq!(join_rel(b".", b"./a"), b"./a");
    assert_eq!(join_rel(b"./usr/local", b"./bin"), b"./usr/local/bin");
}

#[test]
fn the_main_segment_keeps_every_pattern() {
    let p = ["./private/var/db/SystemKey", "*.log", ".DS_Store"];
    assert_eq!(derived(&p, "."), p);
}

#[test]
fn patterns_are_made_relative_to_the_segment() {
    let p = [
        "./private/var/db/SystemKey", // inside ./private
        "./Users/*/Library/Caches",   // inside ./Users, wildcard below it
        "./Library/Caches",           // another segment
        ".DS_Store",                  // name only: everywhere
        "./private",                  // the segment itself: not walked at all
        "./*/tmp",                    // a wildcard may stand for the segment
        "./usr/local/x",              // below a firmlink that is nested
    ];
    assert_eq!(
        derived(&p, "./private"),
        ["./var/db/SystemKey", ".DS_Store", "./tmp"]
    );
    assert_eq!(
        derived(&p, "./Users"),
        ["./*/Library/Caches", ".DS_Store", "./tmp"]
    );
    assert_eq!(derived(&p, "./usr/local"), [".DS_Store", "./x"]);
    // Components match one at a time, so `*` does not reach across a `/`.
    assert_eq!(derived(&["./*/x"], "./a/b"), Vec::<String>::new());
    assert_eq!(derived(&["./*/b/x"], "./a/b"), ["./x"]);
}

#[test]
fn the_root_inode_is_read_from_the_first_entry() {
    let report = b"#\t   tree: /x\n\n# .\n/set type=file uid=0 inode=7\n\
        .               type=dir nlink=20 size=640 \\\n                \
        flags=sunlnk \\\n                inode=1152921500311879682\n    \
        a   type=file inode=5\n";
    assert_eq!(root_inode(report), Some(1_152_921_500_311_879_682));
    // Not the root, or no inode.
    assert_eq!(root_inode(b"# .\nb type=dir inode=3\n"), None);
    assert_eq!(
        root_inode(b"# .\n.   type=dir size=1\n    a type=file inode=5\n"),
        None
    );
    assert_eq!(root_inode(b"# only comments\n"), None);
}

#[test]
fn quoting() {
    assert_eq!(sql_quote("it's"), "'it''s'");
    assert_eq!(sh_quote("it's"), "'it'\\''s'");
}

// ---- a whole run on a temporary tree ----

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("duckdb-mtree-seg-{}-{tag}", std::process::id()));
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

#[allow(clippy::unnecessary_wraps)] // the signature of the test it replaces
fn standin(dir: &Path, _parent: crate::firmlinks::FileId) -> io::Result<bool> {
    Ok(dir
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with("fl_")))
}

fn never_called(_: &Path, _: crate::firmlinks::FileId) -> io::Result<bool> {
    panic!("the scan ran again");
}

const FAKE_MTREE: &str = r#"#!/bin/sh
# usage: fake-mtree [-c] [-x] -X <exclude> -p <dir>
# (portable: `ls -di` prints the inode on both GNU and BSD systems, `stat -c` only on GNU)
X=; P=
while [ $# -gt 0 ]; do
  case "$1" in -X) X=$2; shift 2;; -p) P=$2; shift 2;; *) shift;; esac
done
echo "$P|$X" >> "$LOG"
if [ -e "$P/FAIL" ]; then echo "mtree: FAIL: Operation not permitted" >&2; exit 1; fi
printf '#\t   tree: %s\n\n# .\n.               type=dir inode=%s\n' "$P" "$(ls -di "$P" | awk '{print $1}')"
for f in "$P"/* "$P"/.[!.]*; do
  [ -e "$f" ] || continue
  n=${f##*/}
  grep -Fxq -- "./$n" "$X" && continue
  grep -Fxq -- "$n" "$X" && continue
  printf '    %s type=file inode=1\n' "$n"
done
"#;

struct Fixture {
    _t: TempDir,
    cfg: Config,
    log: PathBuf,
}

fn fixture(tag: &str) -> Fixture {
    let t = TempDir::new(tag);
    let root = t.0.join("root");
    for d in ["plain/fl_b/deep", "fl_a/fl_c", "fl_a/sub"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    for f in [
        "top",
        "plain/p",
        "plain/fl_b/b",
        "plain/fl_b/hidden",
        "plain/fl_b/deep/d",
        "fl_a/a",
        "fl_a/secret",
        "fl_a/sub/s",
        "fl_a/fl_c/c",
        "skip.txt",
    ] {
        fs::write(root.join(f), "x").unwrap();
    }
    let user = t.0.join("user-exclude.txt");
    fs::write(&user, "./fl_a/secret\n./plain/fl_b/hidden\nskip.txt\n").unwrap();
    let script = t.0.join("fake-mtree");
    fs::write(&script, FAKE_MTREE).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let log = t.0.join("calls.log");
    // The script reads its log from the environment; a command cannot carry
    // one, so bake the path into a wrapper.
    let wrapper = t.0.join("mtree");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nLOG={} exec {} \"$@\"\n",
            log.display(),
            script.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let cfg = Config {
        root,
        user_exclude: user,
        work: t.0.join("work"),
        command: vec![wrapper.into_os_string(), "-c".into(), "-x".into()],
    };
    Fixture { _t: t, cfg, log }
}

fn names(segs: &[Segment]) -> Vec<&str> {
    segs.iter().map(|s| s.name.as_str()).collect()
}

fn text(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

#[test]
fn firmlinks_become_segments_and_each_is_walked_on_its_own() {
    let f = fixture("whole");
    let mut log = Vec::new();
    let segs = scan_segments(&f.cfg, standin, &mut |l| log.push(l.to_string())).unwrap();

    // Found by walking, nested ones included, in a fixed order.
    assert_eq!(
        names(&segs),
        ["main", "seg-fl_a", "seg-plain%2Ffl_b", "seg-fl_a%2Ffl_c"]
    );
    assert_eq!(
        segs[0].children,
        [b"./fl_a".to_vec(), b"./plain/fl_b".to_vec()]
    );
    assert_eq!(segs[1].children, [b"./fl_c".to_vec()]);
    assert!(segs[2].children.is_empty());

    // The scan did not walk into a firmlink from its parent: each file was read once.
    let total: u32 = segs
        .iter()
        .map(|s| {
            s.stats
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<u32>()
                .unwrap()
        })
        .sum();
    assert_eq!(total, 7, "{log:?}"); // 10 files, 3 of them excluded by the user

    // The user's patterns, made relative to each segment.
    let ex = |i: usize| text(&segs[i].dir.join("exclude.txt"));
    assert_eq!(ex(0), "./fl_a/secret\n./plain/fl_b/hidden\nskip.txt\n");
    assert_eq!(ex(1), "./secret\nskip.txt\n");
    assert_eq!(ex(2), "./hidden\nskip.txt\n");
    assert_eq!(ex(3), "skip.txt\n");
}

fn run_all(f: &Fixture, segs: &[Segment]) -> Vec<String> {
    segs.iter()
        .map(|s| match run_segment(&f.cfg, s).unwrap() {
            RunOutcome::Existing => "existing".to_string(),
            RunOutcome::Made(_) => "made".to_string(),
            RunOutcome::Failed(m) => format!("failed: {m}"),
        })
        .collect()
}

#[test]
fn the_main_run_leaves_the_firmlinks_out_and_each_segment_gets_its_own_start() {
    let f = fixture("run");
    let segs = scan_segments(&f.cfg, standin, &mut |_| {}).unwrap();
    assert_eq!(run_all(&f, &segs), ["made"; 4]);

    // mtree was started once per segment, in its own directory, with its own file.
    let root = f.cfg.root.display().to_string();
    let calls = text(&f.log);
    let started: Vec<&str> = calls
        .lines()
        .map(|l| l.split('|').next().unwrap())
        .collect();
    assert_eq!(
        started,
        [
            root.clone(),
            format!("{root}/fl_a"),
            format!("{root}/plain/fl_b"),
            format!("{root}/fl_a/fl_c"),
        ]
    );

    // The firmlinks are excluded from the segment they are in, and only from it.
    let rx = |i: usize| text(&segs[i].dir.join("run-exclude.txt"));
    assert_eq!(
        rx(0),
        "./fl_a/secret\n./plain/fl_b/hidden\nskip.txt\n./fl_a\n./plain/fl_b\n"
    );
    assert_eq!(rx(1), "./secret\nskip.txt\n./fl_c\n");
    assert_eq!(rx(3), "skip.txt\n");

    // So the main report does not have them, and the segments' reports do.
    let main = text(&segs[0].report());
    assert!(
        main.contains("    top ") && main.contains("    plain "),
        "{main}"
    );
    assert!(
        !main.contains("fl_a") && !main.contains("skip.txt"),
        "{main}"
    );
    let a = text(&segs[1].report());
    assert!(
        a.contains("    a ") && a.contains("    sub ") && !a.contains("secret"),
        "{a}"
    );
    assert!(!a.contains("fl_c"), "{a}");

    // Every report starts in the directory it should.
    for s in &segs {
        let v = verify_segment(&f.cfg, s).unwrap();
        assert!(matches!(v, Verification::Matches(_)), "{}: {v:?}", s.name);
    }
}

#[test]
fn a_second_run_does_nothing_and_the_scan_is_not_repeated() {
    let f = fixture("again");
    let first = scan_segments(&f.cfg, standin, &mut |_| {}).unwrap();
    run_all(&f, &first);
    let calls = text(&f.log);

    let mut log = Vec::new();
    let again = scan_segments(&f.cfg, never_called, &mut |l| log.push(l.to_string())).unwrap();
    assert_eq!(names(&again), names(&first));
    assert_eq!(again[0].children, first[0].children);
    assert!(log.iter().all(|l| l.contains("scanned before")), "{log:?}");
    assert_eq!(run_all(&f, &again), ["existing"; 4]);
    assert_eq!(text(&f.log), calls);
}

#[test]
fn a_work_directory_is_for_one_tree() {
    let f = fixture("tree");
    scan_segments(&f.cfg, standin, &mut |_| {}).unwrap();
    let other = Config {
        root: f.cfg.root.join("plain"),
        user_exclude: f.cfg.user_exclude.clone(),
        work: f.cfg.work.clone(),
        command: f.cfg.command.clone(),
    };
    let e = scan_segments(&other, standin, &mut |_| {}).unwrap_err();
    assert!(e.to_string().contains("use another work directory"), "{e}");
}

#[test]
fn a_failed_segment_leaves_no_report_and_is_tried_again() {
    let f = fixture("fail");
    let segs = scan_segments(&f.cfg, standin, &mut |_| {}).unwrap();
    fs::write(f.cfg.root.join("plain/fl_b/FAIL"), "").unwrap();
    let out = run_all(&f, &segs);
    assert_eq!(out[0], "made");
    assert_eq!(out[2], "failed: mtree: FAIL: Operation not permitted");
    assert_eq!(out[3], "made");
    assert!(!segs[2].report().exists());
    assert!(segs[2].dir.join("stderr.txt").exists());
    assert_eq!(
        verify_segment(&f.cfg, &segs[2]).unwrap(),
        Verification::NoReport
    );

    fs::remove_file(f.cfg.root.join("plain/fl_b/FAIL")).unwrap();
    assert_eq!(
        run_all(&f, &segs),
        ["existing", "existing", "made", "existing"]
    );
}

#[test]
fn a_report_of_another_directory_is_noticed() {
    let f = fixture("differs");
    let segs = scan_segments(&f.cfg, standin, &mut |_| {}).unwrap();
    run_all(&f, &segs);
    let r = segs[1].report();
    let t = text(&r);
    let disk = fs::metadata(f.cfg.root.join("fl_a")).unwrap();
    let tampered = t.replace(&format!("inode={}", disk.ino()), "inode=1");
    assert_ne!(t, tampered);
    fs::write(&r, tampered).unwrap();
    assert_eq!(
        verify_segment(&f.cfg, &segs[1]).unwrap(),
        Verification::Differs {
            report: 1,
            directory: disk.ino()
        }
    );
    // A report made without the inode keyword says nothing either way.
    fs::write(&r, "# .\n.  type=dir\n").unwrap();
    assert_eq!(
        verify_segment(&f.cfg, &segs[1]).unwrap(),
        Verification::NoInode
    );
}

#[test]
fn the_sql_and_the_script_name_every_segment() {
    let f = fixture("sql");
    let segs = scan_segments(&f.cfg, standin, &mut |_| {}).unwrap();
    let work = &f.cfg.work;
    let sql = combine_sql(work, &segs).unwrap();
    for (i, s) in segs.iter().enumerate() {
        assert!(sql.contains(&format!(
            "ATTACH '{}/db/{}.duckdb' AS s{i} (READ_ONLY);",
            work.display(),
            s.name
        )));
        assert!(sql.contains(&format!("FROM s{i}.mtree_entries")));
    }
    assert!(sql.contains("'./plain/fl_b' || substr(path, 2)"), "{sql}");
    assert_eq!(sql.matches("UNION ALL BY NAME").count(), 3);
    assert!(
        sql.contains("SELECT 'main' AS segment, * FROM s0.mtree_entries WHERE path IS NOT NULL")
    );
    // One filter for every segment: the `..` rows have no path.
    assert_eq!(sql.matches("WHERE path IS NOT NULL").count(), 4);

    let sh = import_script(work, &segs, "/opt/it's/duckdb-mtree").unwrap();
    assert!(sh.starts_with("#!/bin/sh\n"));
    assert_eq!(
        sh.matches("'/opt/it'\\''s/duckdb-mtree' import ").count(),
        4
    );
    assert!(sh.contains(&format!(
        "seg-plain%2Ffl_b/report.mtree' '{}/db/seg-plain%2Ffl_b.duckdb'",
        work.display()
    )));
    assert!(sh.contains("rm -f "));
}

#[test]
fn the_import_script_runs_and_calls_the_importer_once_per_segment() {
    // The text of the script is checked above; this runs it. The importer is a
    // stand-in that records its arguments and makes the database file, in a
    // directory with an apostrophe in its name so that the quoting is exercised.
    let f = fixture("run_sh");
    let segs = scan_segments(&f.cfg, standin, &mut |_| {}).unwrap();
    let work = &f.cfg.work;
    let t = TempDir::new("importer");
    let dir = t.0.join("it's");
    fs::create_dir_all(&dir).unwrap();
    let importer = dir.join("duckdb-mtree");
    fs::write(
        &importer,
        "#!/bin/sh\n[ \"$1\" = import ] || exit 64\n\
         echo \"$2|$3|$4\" >> \"$(dirname \"$0\")/calls.txt\"\n: > \"$3\"\n",
    )
    .unwrap();
    fs::set_permissions(&importer, fs::Permissions::from_mode(0o755)).unwrap();

    let script = work.join("import.sh");
    let sh = import_script(work, &segs, importer.to_str().unwrap()).unwrap();
    fs::write(&script, sh).unwrap();
    let run = || {
        std::process::Command::new("sh")
            .arg(&script)
            .status()
            .unwrap()
    };

    assert!(run().success());
    let calls = fs::read_to_string(dir.join("calls.txt")).unwrap();
    assert_eq!(calls.lines().count(), segs.len(), "{calls}");
    for seg in &segs {
        let db = work.join("db").join(format!("{}.duckdb", seg.name));
        assert!(db.is_file(), "{}", db.display());
        let report = seg.report();
        assert!(
            calls.contains(&format!("{}|{}|", report.display(), db.display())),
            "{calls}"
        );
    }
    // A second run replaces the databases instead of failing on them.
    assert!(run().success());
    let calls = fs::read_to_string(dir.join("calls.txt")).unwrap();
    assert_eq!(calls.lines().count(), 2 * segs.len());

    // An importer that fails stops the script with a failure status.
    let sh = import_script(work, &segs, "/bin/false").unwrap();
    fs::write(&script, sh).unwrap();
    assert!(!run().success());
}
