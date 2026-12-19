//! Tests that need no database: the `link` keyword, directories that mtree
//! does not close, and the names mtree escapes.
//!
//! `loop_and_links.txt` is an excerpt of a report of a macOS Catalina data
//! volume made with `mtree -c -x`, copied line for line. In it mtree walked
//! into the system volume, through the firmlink `Applications`, and met the data
//! volume mounted at `System/Volumes/Data`. It printed that directory, which has
//! the inode of the report's own root, without a `..`.

use crate::{Parsed, Row, parse, parse_lenient, render, unvis, vis_name};

const EXCERPT: &str = include_str!("../../testdata/mtree_out/loop_and_links.txt");

fn paths(parsed: &Parsed) -> Vec<&str> {
    parsed
        .rows
        .iter()
        .filter_map(|r| r.path.as_deref())
        .collect()
}

fn row<'a>(parsed: &'a Parsed, path: &str) -> &'a Row {
    parsed
        .rows
        .iter()
        .find(|r| r.path.as_deref() == Some(path))
        .unwrap_or_else(|| panic!("no entry {path}"))
}

#[test]
fn the_excerpt_renders_back_identically() {
    let rendered = render(&parse(EXCERPT).unwrap()).unwrap();
    assert_eq!(rendered, EXCERPT);
}

#[test]
fn directories_after_a_loop_get_the_right_paths() {
    let parsed = parse(EXCERPT).unwrap();
    let all = paths(&parsed);

    // The loop: the entry is the volume's own root.
    assert_eq!(
        row(&parsed, "./System/Volumes/Data").inode,
        row(&parsed, ".").inode
    );

    // What follows it is a sibling of `Volumes`, and `Users` is a top-level
    // directory. Counting `..` lines alone put them one level too deep.
    for want in ["./System/iOSSupport", "./Users"] {
        assert!(all.contains(&want), "{want} is not in {all:?}");
    }
    assert!(
        !all.iter().any(
            |p| p.starts_with("./System/Volumes/iOSSupport") || p.starts_with("./System/Users")
        ),
        "{all:?}"
    );
}

#[test]
fn a_comment_that_does_not_fit_moves_nothing() {
    // The first comment names a directory the stack does not hold, the second
    // names another directory than the one that follows. Neither may change a path.
    let text = "\
# ./elsewhere/else
.               type=dir
    a
# ./a
b               type=dir
    c
..
..
";
    let parsed = parse(text).unwrap();
    assert_eq!(paths(&parsed), [".", "./a", "./b", "./b/c"]);
}

#[test]
fn symlink_targets_are_decoded() {
    let parsed = parse(EXCERPT).unwrap();
    let links: Vec<&Row> = parsed.rows.iter().filter(|r| r.link.is_some()).collect();
    assert!(!links.is_empty());
    for r in &links {
        assert_eq!(r.entry_type.as_deref(), Some("link"), "{r:?}");
        assert!(!r.link.as_deref().unwrap().contains("\\040"), "{r:?}");
    }
    // The target of one of them has a space, which mtree wrote as \040.
    assert!(
        links
            .iter()
            .any(|r| r.link.as_deref().unwrap().contains(' '))
    );
}

#[test]
fn link_is_written_after_time_and_before_flags_and_btime() {
    let rows = vec![
        Row {
            source_line: 1,
            path: Some(".".into()),
            entry_type: Some("dir".into()),
            ..Row::default()
        },
        Row {
            source_line: 2,
            path: Some("./l".into()),
            entry_type: Some("link".into()),
            size: Some(3),
            mtime_ns: Some(5),
            link: Some("a b".into()),
            flags: Some("restricted".into()),
            btime_ns: Some(7),
            ..Row::default()
        },
        Row {
            source_line: 3,
            ..Row::default()
        },
    ];
    let text = render(&Parsed {
        rows,
        meta: Vec::new(),
    })
    .unwrap();
    let at = |k: &str| text.find(k).unwrap_or_else(|| panic!("{k} in {text}"));
    assert!(at("time=") < at("link="), "{text}");
    assert!(at("link=") < at("flags="), "{text}");
    assert!(at("flags=") < at("btime="), "{text}");
    assert!(text.contains("link=a\\040b"), "{text}");
}

#[test]
fn keywords_without_a_column_are_refused_unless_the_parse_is_lenient() {
    let text = ".               type=dir foo=1\n..\n";
    let err = format!("{:#}", parse(text).unwrap_err());
    assert!(err.contains("foo"), "{err}");

    let parsed = parse_lenient(text).unwrap();
    assert_eq!(parsed.rows[0].path.as_deref(), Some("."));
}

#[test]
fn glob_characters_in_names_are_escaped_like_mtree_does() {
    // From a report of a whole volume: `[` and `*` are escaped wherever they
    // are in a name, `]` is not.
    assert_eq!(vis_name("[.1"), "\\133.1");
    assert_eq!(vis_name("a[b"), "a\\133b");
    assert_eq!(vis_name("help*10.14"), "help\\05210.14");
    assert_eq!(vis_name("[2026-12-10]=x"), "\\1332026-12-10]=x");
    // `?` is the third glob character. No report available had one.
    assert_eq!(vis_name("a?b"), "a\\077b");
    for name in ["[.1", "help*10.14", "a?b", "x]y"] {
        assert_eq!(unvis(&vis_name(name)).unwrap(), name);
    }
}

/// Real reports made by `mtree-segments` on a macOS Catalina data volume (copied
/// whole): `xattrsdigest` comes after `ptime`, and `acldigest` after `inode`.
/// Rendering them from the parsed rows has to give the same text, which only
/// happens if the keywords are written in mtree's order, because the lines wrap
/// at 80 columns.
#[test]
fn keywords_are_written_in_the_order_of_a_real_report() {
    let main = include_str!("../../testdata/mtree_out/data_main_segment.txt");
    let root = include_str!("../../testdata/mtree_out/data_segment_root.txt");
    // The samples have to keep what they are there for.
    assert!(main.contains("inode=1152921500311879682 \\\n                acldigest="));
    assert!(root.contains("ptime=1796223495.992689149 \\\n                xattrsdigest="));
    for (name, text) in [("main", main), ("root", root)] {
        let rendered = render(&parse(text).unwrap()).unwrap();
        assert_eq!(rendered, text, "{name}");
    }
}

// ---- The path stack with unusual input -----------------------------------
//
// The stack is corrected from the `# ./a/b` comments mtree writes. These tests
// pin what happens when they are missing, odd, or when the report stops early.
// None of the texts below is a real report; the entries are only as long as the
// parser needs.

#[test]
fn without_path_comments_the_paths_come_from_the_dotdot_lines() {
    let text = "\
.               type=dir
a               type=dir
f               type=file
..
b               type=dir
..
..
";
    let parsed = parse(text).unwrap();
    assert_eq!(paths(&parsed), [".", "./a", "./a/f", "./b"]);
}

#[test]
fn without_path_comments_an_unclosed_directory_puts_later_entries_one_level_too_deep() {
    // A limit, not a goal: `loop` is printed without a `..`, as mtree does for a
    // loop, and with no comment there is nothing to show that. Reports made by
    // mtree on macOS always have the comments.
    let text = "\
.               type=dir
a               type=dir
loop            type=dir
..
b               type=dir
..
..
..
";
    let parsed = parse(text).unwrap();
    assert_eq!(paths(&parsed), [".", "./a", "./a/loop", "./a/b"]);
}

#[test]
fn a_comment_before_dotdot_drops_the_directories_mtree_did_not_close() {
    // The comment before `..` names the directory being closed, here `a`. `loop`
    // is open on top of it, so it is dropped, and `g`, a file, which has no
    // comment of its own to correct it, belongs to `.`. A hand-written comment
    // that names a shallower directory than the one being closed is the same
    // thing to the parser, so it is trusted in the same way.
    let text = "\
# .
.               type=dir
# ./a
a               type=dir
# ./a/loop
loop            type=dir
# ./a
..
g               type=file
# ./b
b               type=dir
# ./b
..
# .
..
";
    let parsed = parse(text).unwrap();
    assert_eq!(paths(&parsed), [".", "./a", "./a/loop", "./g", "./b"]);
}

#[test]
fn a_comment_only_applies_to_the_entry_right_after_it() {
    // `# ./a/q` would put the directory `q` under `a`, but a file comes first and
    // uses it up, so `q` goes where the stack says, under `b`.
    let text = "\
.               type=dir
a               type=dir
b               type=dir
# ./a/q
f               type=file
q               type=dir
..
..
..
..
";
    let parsed = parse(text).unwrap();
    assert_eq!(paths(&parsed), [".", "./a", "./a/b", "./a/b/f", "./a/b/q"]);
}

#[test]
fn a_directory_name_with_a_trailing_space_is_kept_but_its_comment_cannot_correct_anything() {
    // mtree writes the name as `a\040`. The comment line is trimmed, so its `a`
    // no longer matches the name and the comment is ignored. With every
    // directory closed that changes nothing.
    let text = "\
# .
.               type=dir
# ./a\x20
a\\040            type=dir
f               type=file
..
b               type=dir
..
..
";
    let parsed = parse(text).unwrap();
    assert_eq!(paths(&parsed), [".", "./a ", "./a /f", "./b"]);
}

#[test]
fn a_report_that_stops_early_still_parses() {
    // mtree stops at the first file it may not read (for example `SystemKey`) and
    // leaves every open directory open. Such a report is what `check` looks at,
    // so open directories at the end of the file must not be an error.
    let text = "\
# .
.               type=dir
# ./a
a               type=dir
f               type=file
";
    let parsed = parse(text).unwrap();
    assert_eq!(paths(&parsed), [".", "./a", "./a/f"]);
}

#[test]
fn a_report_cut_in_the_middle_of_an_entry_is_refused() {
    let err = format!("{:#}", parse(".               type=dir \\\n").unwrap_err());
    assert!(err.contains("continuation at end of file"), "{err}");
}

#[test]
fn dotdot_with_no_open_directory_is_refused() {
    let err = format!("{:#}", parse("..\n").unwrap_err());
    assert!(err.contains("empty directory stack"), "{err}");
    let err = format!(
        "{:#}",
        parse(".               type=dir\n.. x\n").unwrap_err()
    );
    assert!(err.contains("junk after"), "{err}");
}
