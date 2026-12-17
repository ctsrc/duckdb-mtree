//! Roundtrip tests: mtree text -> DuckDB -> mtree text must come back
//! byte-for-byte identical.
//!
//! Inputs are read from `testdata/mtree_out/<name>.txt`. The databases are
//! written to `testdata/mtree_duckdb/<name>.duckdb`, staged through
//! `testdata/mtree_duckdb/<name>_staged.parquet` (the same paths the README
//! uses), replacing whatever earlier runs left there.

use crate::{export_to_string, format_ns, load, parse, parse_ns, render, unvis, vis_name};
use duckdb::Connection;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const SAMPLES: [&str; 6] = [
    "a",
    "b",
    "b_surfer",
    "loop_and_links",
    "data_main_segment",
    "data_segment_root",
];

fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

fn read_sample(name: &str) -> String {
    let path = testdata().join("mtree_out").join(format!("{name}.txt"));
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

fn remove_if_exists(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => panic!("removing {}: {e}", path.display()),
    }
}

/// Panic with the first differing line instead of dumping two whole reports.
fn assert_same_text(what: &str, expected: &str, actual: &str) {
    if expected == actual {
        return;
    }
    let e: Vec<&str> = expected.split('\n').collect();
    let a: Vec<&str> = actual.split('\n').collect();
    for i in 0..e.len().max(a.len()) {
        if e.get(i) != a.get(i) {
            panic!(
                "{what}: first difference at line {}\n  expected: {:?}\n    actual: {:?}",
                i + 1,
                e.get(i),
                a.get(i)
            );
        }
    }
    unreachable!("texts differ but all lines are equal");
}

/// The full pipeline for one sample: parse, load into a fresh DuckDB file,
/// export from that file, compare with the original text.
fn db_roundtrip(name: &str) {
    let original = read_sample(name);

    let out_dir = testdata().join("mtree_duckdb");
    fs::create_dir_all(&out_dir).unwrap();
    let db = out_dir.join(format!("{name}.duckdb"));
    let wal = out_dir.join(format!("{name}.duckdb.wal"));
    let stage = out_dir.join(format!("{name}_staged.parquet"));
    for p in [&db, &wal, &stage] {
        remove_if_exists(p);
    }
    let (db_str, stage_str) = (db.to_str().unwrap(), stage.to_str().unwrap());

    let parsed = parse(&original).unwrap();
    load(&parsed, db_str, stage_str).unwrap();

    // The load itself: every row and every non-entry line made it in.
    // (Scoped so this connection is closed before `export` reopens the file.)
    {
        let conn = Connection::open(&db).unwrap();
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("mtree_entries"), parsed.rows.len() as i64, "{name}");
        assert_eq!(count("mtree_lines"), parsed.meta.len() as i64, "{name}");
    }

    let regenerated = export_to_string(db_str).unwrap();
    assert_same_text(name, &original, &regenerated);
}

#[test]
fn roundtrip_a() {
    db_roundtrip("a");
}

#[test]
fn roundtrip_b() {
    db_roundtrip("b");
}

#[test]
fn roundtrip_b_surfer() {
    db_roundtrip("b_surfer");
}

/// Symbolic links (the `link` column) and a directory that mtree prints
/// without a closing `..`.
#[test]
fn roundtrip_loop_and_links() {
    db_roundtrip("loop_and_links");
}

/// Real reports of a macOS Catalina data volume, made by `mtree-segments`: the
/// main segment (`xattrsdigest`, `acldigest`, `cksum`, the digests, `flags`) and
/// a firmlink's root. The export of the first one failed on a real volume until
/// the keywords were put in mtree's order.
#[test]
fn roundtrip_data_main_segment() {
    db_roundtrip("data_main_segment");
}

#[test]
fn roundtrip_data_segment_root() {
    db_roundtrip("data_segment_root");
}

/// Same check without DuckDB in the middle, which separates a bug in the text
/// regeneration from a bug in loading or reading the database.
#[test]
fn render_matches_input_without_database() {
    for name in SAMPLES {
        let original = read_sample(name);
        let rendered = render(&parse(&original).unwrap()).unwrap();
        assert_same_text(name, &original, &rendered);
    }
}

#[test]
fn names_survive_vis_and_unvis() {
    for name in [
        "plain",
        "with space",
        "tab\there",
        "new\nline",
        "back\\slash",
        "#hash",
        "bell\u{7}",
        "del\u{7f}",
        "√2",
        "🍔",
        "🏄🏼‍♀️",
        "digit-after-escape-√2",
    ] {
        let encoded = vis_name(name);
        assert!(encoded.is_ascii(), "{encoded:?}");
        assert!(!encoded.contains(' ') && !encoded.starts_with('#'));
        assert_eq!(unvis(&encoded).unwrap(), name, "via {encoded:?}");
    }
    // The escapes that appear in the sample reports.
    assert_eq!(vis_name("🍔"), "\\360\\237\\215\\224");
    assert_eq!(vis_name("√2"), "\\342\\210\\2322");
}

#[test]
fn timestamps_survive_parse_and_format() {
    for s in [
        "1796932661.987521066",
        "1796932661.000000001",
        "0.000000000",
        "-5.500000000",
        "-1.999999500",
    ] {
        assert_eq!(format_ns(parse_ns(s).unwrap()), s);
    }
}
