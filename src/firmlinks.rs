//! Firmlink awareness for macOS Catalina and later.
//!
//! On a macOS system, some directories of the user data volume are
//! *firmlinks*: the system presents them in two places at once, for example
//! `/Applications` and `/System/Volumes/Data/Applications`. Stepping out of
//! one with `..` does not lead back to the directory it was entered from, but
//! to the matching directory of the combined namespace, which is `/` for
//! `/System/Volumes/Data/Applications`.
//!
//! mtree(8) walks a tree using relative names, stepping back out of each
//! directory with `..`. After it leaves a firmlink, the names it visits next
//! are looked up in the wrong directory. That either fails (`sw: No such file
//! or directory`) or describes files of the read-only system volume under
//! names of the data volume.
//!
//! This module provides:
//!
//! * [`parse_firmlinks`] / [`load_firmlinks_file`]: the system's list of
//!   firmlinks (`/usr/share/firmlinks`)
//! * [`dotdot_escapes`] and friends: a direct test of the property that
//!   breaks mtree, which needs no list and also finds nested firmlinks
//! * [`reconcile`]: compares what the test found with the system's list
//! * [`check`]: examines an mtree report of the data volume for signs that it
//!   was affected

use crate::Parsed;
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Where macOS keeps its list of firmlinks.
pub const SYSTEM_FIRMLINKS_FILE: &str = "/usr/share/firmlinks";

/// The user data volume as seen from the combined namespace.
pub const DATA_VOLUME_ROOT: &str = "/System/Volumes/Data";

// ---------------------------------------------------------------------------
// The system's list
// ---------------------------------------------------------------------------

/// One line of `/usr/share/firmlinks`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Firmlink {
    /// Where it appears in the combined namespace, e.g. `/usr/local`.
    pub system_path: String,
    /// Where it lives on the data volume, relative to the volume's root and
    /// without a leading `./`, e.g. `usr/local`.
    pub data_path: String,
}

impl Firmlink {
    /// The data-volume path in mtree's relative form, e.g. `./usr/local`.
    #[must_use]
    pub fn rel(&self) -> Vec<u8> {
        format!("./{}", self.data_path).into_bytes()
    }
}

/// Parse the text of a firmlinks file: two whitespace-separated columns per
/// line, the path in the combined namespace and the path on the data volume.
///
/// # Errors
///
/// Fails on a line that does not have both columns, whose first column is not
/// an absolute path, or whose second column is empty, absolute, or contains
/// `..`.
pub fn parse_firmlinks(text: &str) -> Result<Vec<Firmlink>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (system, data) = line
            .split_once(char::is_whitespace)
            .with_context(|| format!("line {}: expected two columns", n + 1))?;
        let data = data.trim().trim_end_matches('/');
        if !system.starts_with('/') {
            bail!("line {}: {system:?} is not an absolute path", n + 1);
        }
        if data.is_empty() || data.starts_with('/') || data.split('/').any(|c| c == "..") {
            bail!("line {}: bad data-volume path {data:?}", n + 1);
        }
        out.push(Firmlink {
            system_path: system.to_string(),
            data_path: data.to_string(),
        });
    }
    Ok(out)
}

/// Read and parse a firmlinks file.
///
/// # Errors
///
/// Fails if the file cannot be read or does not parse.
pub fn load_firmlinks_file(path: &Path) -> Result<Vec<Firmlink>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse_firmlinks(&text).with_context(|| format!("parsing {}", path.display()))
}

// ---------------------------------------------------------------------------
// Detection on a live file system
// ---------------------------------------------------------------------------

/// Device and inode number of a file.
pub type FileId = (u64, u64);

/// The identity of `path`, following symbolic links.
///
/// # Errors
///
/// Fails if `path` cannot be examined.
pub fn file_id(path: &Path) -> io::Result<FileId> {
    let md = fs::metadata(path)?;
    Ok((md.dev(), md.ino()))
}

/// Whether stepping out of `dir` with `..` leads somewhere other than the
/// directory identified by `parent`. That is exactly what makes mtree resolve
/// names in the wrong place after it has walked `dir`.
///
/// # Errors
///
/// Fails if `dir/..` cannot be examined.
pub fn dotdot_differs(dir: &Path, parent: FileId) -> io::Result<bool> {
    Ok(file_id(&dir.join(".."))? != parent)
}

/// Like [`dotdot_differs`], with the parent given as a path.
///
/// # Errors
///
/// Fails if `dir/..` or `parent` cannot be examined.
pub fn dotdot_escapes(dir: &Path, parent: &Path) -> io::Result<bool> {
    dotdot_differs(dir, file_id(parent)?)
}

/// The first directory on the way from `root` to `rel` (in mtree's `./a/b`
/// form, `rel` itself included) that is a firmlink, if any.
///
/// Returns `None` when the path contains none, and also when a component
/// cannot be examined, for instance because `rel` ends in a regular file.
#[must_use]
pub fn firmlink_on_path(root: &Path, rel: &[u8]) -> Option<Vec<u8>> {
    let rest = rel.strip_prefix(b"./")?;
    let mut prefix = b".".to_vec();
    let mut parent = root.to_path_buf();
    for comp in rest.split(|&b| b == b'/').filter(|c| !c.is_empty()) {
        prefix.push(b'/');
        prefix.extend_from_slice(comp);
        let dir = parent.join(OsStr::from_bytes(comp));
        match dotdot_escapes(&dir, &parent) {
            Ok(true) => return Some(prefix),
            Ok(false) => parent = dir,
            Err(_) => return None,
        }
    }
    None
}

/// How the firmlinks found by [`dotdot_escapes`] compare with the system's list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reconciliation {
    /// Found, and listed.
    pub agreed: Vec<Vec<u8>>,
    /// Found, but not in the list.
    pub detected_only: Vec<Vec<u8>>,
    /// In the list and present on disk, but not found.
    pub listed_only: Vec<Vec<u8>>,
}

impl Reconciliation {
    /// True when the two sources agree completely.
    #[must_use]
    pub const fn is_exact(&self) -> bool {
        self.detected_only.is_empty() && self.listed_only.is_empty()
    }
}

/// Compare what [`dotdot_escapes`] found with the system's list.
///
/// `detected` holds relative paths below `root` in `./a/b` form. List entries
/// whose directory does not exist under `root` are ignored: a machine does not
/// have every firmlink.
#[must_use]
pub fn reconcile(root: &Path, detected: &[Vec<u8>], listed: &[Firmlink]) -> Reconciliation {
    let listed_rel: Vec<Vec<u8>> = listed.iter().map(Firmlink::rel).collect();
    let mut r = Reconciliation::default();
    for d in detected {
        if listed_rel.contains(d) {
            r.agreed.push(d.clone());
        } else {
            r.detected_only.push(d.clone());
        }
    }
    for l in listed_rel {
        if !detected.contains(&l) && crate::disallowed::rel_to_path(root, &l).is_dir() {
            r.listed_only.push(l);
        }
    }
    r
}

// ---------------------------------------------------------------------------
// Checking a report
// ---------------------------------------------------------------------------

/// How far a report can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The report is not of the data volume, so the list does not apply.
    NotApplicable,
    /// No sign of a problem.
    Clean,
    /// The walk went through firmlinks, so names visited afterwards may have
    /// been resolved in the wrong directory. Not proven for any entry.
    PossiblyAffected,
    /// The report contains entries that should not exist on the data volume.
    Wrong,
}

/// The first entry that mtree looked up after leaving a firmlink.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Affected {
    /// The firmlink that was left, e.g. `Applications`.
    pub after: String,
    /// Source line of the first entry after it.
    pub line: u64,
    /// How many entries the report has from there on.
    pub entries_after: usize,
}

/// An entry found where the data volume can only have firmlinks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intruder {
    pub path: String,
    pub line: u64,
    /// Entries below it.
    pub below: usize,
}

/// Entries below `System/Volumes/Data` in a report of `/`: the data volume,
/// which a report of the system volume should not have walked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataWalk {
    /// Source line of the first of them.
    pub line: u64,
    /// How many entries are below `System/Volumes/Data`.
    pub entries: usize,
}

/// What [`check`] found.
#[derive(Clone, Debug)]
pub struct CheckReport {
    /// The `tree:` of the report's header, if it has one.
    pub tree: Option<String>,
    /// Whether the firmlinks list was applied.
    pub applicable: bool,
    /// Entries in the report.
    pub entries: usize,
    /// Firmlink directories that appear in the report, with their source lines.
    pub present: Vec<(String, u64)>,
    pub first_affected: Option<Affected>,
    pub intruders: Vec<Intruder>,
    /// Whether the report is of the system volume, `/`, and was examined as
    /// such. The firmlinks list is not applied to it.
    pub system_volume: bool,
    /// For a report of `/`: whether mtree walked into the data volume.
    pub data_walked: Option<DataWalk>,
}

fn report_is_of_root(tree: &Option<String>) -> bool {
    tree.as_deref() == Some("/")
}

/// The tree an mtree report was made from, from its `# tree: ...` header line.
fn report_tree(parsed: &Parsed) -> Option<String> {
    parsed
        .meta
        .iter()
        .filter(|(_, kind, _)| *kind == "comment")
        .find_map(|(_, _, text)| {
            let t = text.trim_start_matches('#').trim();
            t.strip_prefix("tree:").map(|v| {
                let v = v.trim().trim_end_matches('/');
                if v.is_empty() { "/" } else { v }.to_string()
            })
        })
}

/// Examine the report of a data volume for signs that mtree resolved names in
/// the wrong directory after leaving a firmlink.
///
/// Two things are looked for. The first is the walk itself: every entry
/// that follows a firmlink in the report was looked up after mtree left it, so
/// each may have been resolved in the wrong place. This cannot show that any
/// particular entry is wrong. The second is proof. On the data volume the
/// directories that lead to a firmlink, such as `usr` for `usr/local`, hold
/// nothing but firmlinks, so any other entry there most likely came from the
/// system volume.
///
/// The list only describes the data volume, so the report is only examined if
/// its header says it was made from `/System/Volumes/Data`, or `assume_data`
/// is set.
///
/// A report of the system volume, `/`, is examined for one thing: whether mtree
/// walked into the data volume through `System/Volumes/Data`. On a machine
/// where `/` and the data volume have the same device number, `-x` does not
/// stop it, and once in the data volume it meets the firmlinks. Such a report
/// is wrong. (Walking the firmlinks by their names from `/` is a different
/// matter: from there `..` leads back to `/`.)
#[must_use]
pub fn check(parsed: &Parsed, firmlinks: &[Firmlink], assume_data: bool) -> CheckReport {
    let tree = report_tree(parsed);
    let tree_for_flag = tree.clone();
    let applicable = assume_data || tree.as_deref() == Some(DATA_VOLUME_ROOT);

    // (source line, path, entry type) of every entry, in report order. The
    // report's own first entry is the directory `.`, which gives every path a
    // leading `./`; it is taken off to match the list.
    let rows: Vec<(u64, &str, Option<&str>)> = parsed
        .rows
        .iter()
        .filter_map(|r| {
            r.path.as_deref().map(|p| {
                (
                    r.source_line,
                    p.strip_prefix("./").unwrap_or(p),
                    r.entry_type.as_deref(),
                )
            })
        })
        .collect();
    let mut report = CheckReport {
        tree,
        applicable,
        entries: rows.len(),
        present: Vec::new(),
        first_affected: None,
        intruders: Vec::new(),
        system_volume: !assume_data && report_is_of_root(&tree_for_flag),
        data_walked: None,
    };
    if report.system_volume {
        let prefix = format!("{}/", DATA_VOLUME_ROOT.trim_start_matches('/'));
        let mut walk: Option<DataWalk> = None;
        for &(line, path, _) in &rows {
            if path.starts_with(&prefix) {
                walk.get_or_insert(DataWalk { line, entries: 0 }).entries += 1;
            }
        }
        report.data_walked = walk;
        return report;
    }
    if !applicable {
        return report;
    }

    let links: HashSet<&str> = firmlinks.iter().map(|f| f.data_path.as_str()).collect();
    // Directories that exist on the data volume only to hold firmlinks.
    let mut scaffold: HashSet<&str> = HashSet::new();
    for l in &links {
        for (i, _) in l.match_indices('/') {
            scaffold.insert(&l[..i]);
        }
    }

    // Firmlinks present in the report, and the earliest point at which the walk
    // came back out of one.
    let mut earliest: Option<(usize, String)> = None;
    for (i, &(line, path, ty)) in rows.iter().enumerate() {
        if ty != Some("dir") || !links.contains(path) {
            continue;
        }
        report.present.push((path.to_string(), line));
        let prefix = format!("{path}/");
        let next = rows[i + 1..]
            .iter()
            .position(|&(_, p, _)| !p.starts_with(&prefix))
            .map(|k| i + 1 + k);
        if let Some(j) = next
            && earliest.as_ref().is_none_or(|(e, _)| j < *e)
        {
            earliest = Some((j, path.to_string()));
        }
    }
    report.first_affected = earliest.map(|(j, after)| Affected {
        after,
        line: rows[j].0,
        entries_after: rows.len() - j,
    });

    // Entries where only firmlinks can be.
    let mut under = String::new();
    for &(line, path, _) in &rows {
        if !under.is_empty() && path.starts_with(&under) {
            if let Some(last) = report.intruders.last_mut() {
                last.below += 1;
            }
            continue;
        }
        if let Some((parent, _)) = path.rsplit_once('/')
            && scaffold.contains(parent)
            && !scaffold.contains(path)
            && !links.contains(path)
        {
            report.intruders.push(Intruder {
                path: path.to_string(),
                line,
                below: 0,
            });
            under = format!("{path}/");
        }
    }
    report
}

impl CheckReport {
    /// How many entries are among the intruders or below them.
    #[must_use]
    pub fn intruder_entries(&self) -> usize {
        self.intruders.iter().map(|i| 1 + i.below).sum()
    }

    #[must_use]
    pub const fn verdict(&self) -> Verdict {
        if self.system_volume {
            if self.data_walked.is_some() {
                Verdict::Wrong
            } else {
                Verdict::Clean
            }
        } else if !self.applicable {
            Verdict::NotApplicable
        } else if !self.intruders.is_empty() {
            Verdict::Wrong
        } else if self.first_affected.is_some() {
            Verdict::PossiblyAffected
        } else {
            Verdict::Clean
        }
    }
}

/// Longest list printed before the rest is summarised.
const MAX_LISTED: usize = 20;

impl fmt::Display for CheckReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "tree:     {}",
            self.tree.as_deref().unwrap_or("(not stated in the report)")
        )?;
        writeln!(f, "entries:  {}", self.entries)?;

        if self.system_volume {
            return match &self.data_walked {
                Some(w) => writeln!(
                    f,
                    "\nmtree walked into the data volume: {} entries are below \
                     {DATA_VOLUME_ROOT} (the first at line {}).\n\
                     A report of the system volume should not have them. There, mtree met the\n\
                     firmlinks and went on in the wrong directory, so those entries are not\n\
                     reliable, and the data volume is in the report twice.\n\
                     Leave out ./System/Volumes/Data (and the firmlinks, if the report is to\n\
                     hold the system volume alone). -x does not do it: the system volume and\n\
                     the data volume can have the same device number.\n\
                     \nWRONG: the report of / contains the data volume.",
                    w.entries, w.line
                ),
                None => writeln!(
                    f,
                    "\nOK: nothing is below {DATA_VOLUME_ROOT}, so mtree did not walk into the data volume."
                ),
            };
        }

        if !self.applicable {
            writeln!(
                f,
                "\nNot checked: the firmlinks list describes the data volume, \
                 {DATA_VOLUME_ROOT}, and this report is not of it.\n\
                 Use --assume-data to check it anyway."
            )?;
            return Ok(());
        }

        writeln!(
            f,
            "\nfirmlink directories in the report: {}",
            self.present.len()
        )?;
        for (path, line) in self.present.iter().take(MAX_LISTED) {
            writeln!(f, "  {path}  (line {line})")?;
        }
        if self.present.len() > MAX_LISTED {
            writeln!(f, "  ... and {} more", self.present.len() - MAX_LISTED)?;
        }

        if let Some(a) = &self.first_affected {
            writeln!(
                f,
                "\nmtree left the firmlink {} and went on at line {}.\n\
                 The {} entries from there on were looked up after that, and may have\n\
                 been resolved in the wrong directory.",
                a.after, a.line, a.entries_after
            )?;
        }

        if !self.intruders.is_empty() {
            writeln!(
                f,
                "\nentries where the data volume has nothing but firmlinks: {}",
                self.intruders.len()
            )?;
            for i in self.intruders.iter().take(MAX_LISTED) {
                writeln!(
                    f,
                    "  {}  (line {}, {} entries below)",
                    i.path, i.line, i.below
                )?;
            }
            if self.intruders.len() > MAX_LISTED {
                writeln!(f, "  ... and {} more", self.intruders.len() - MAX_LISTED)?;
            }
            let n = self.intruder_entries();
            let tenths = n * 1000 / self.entries.max(1);
            writeln!(
                f,
                "  together with what is below them: {n} of {} entries ({}.{}%)",
                self.entries,
                tenths / 10,
                tenths % 10
            )?;
        }

        let verdict = match self.verdict() {
            Verdict::Wrong => {
                "WRONG: the report contains entries that should not exist on the data volume.\n\
                 They most likely come from the system volume."
            }
            Verdict::PossiblyAffected => {
                "POSSIBLY AFFECTED: the walk went through firmlinks. Nothing shows that\n\
                 an entry is wrong, but it cannot be ruled out."
            }
            _ => "OK: no firmlink directory is followed by other entries in the report.",
        };
        writeln!(f, "\n{verdict}")
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    /// The contents of `/usr/share/firmlinks` on macOS Catalina 10.15.8.
    const CATALINA: &str = "/AppleInternal\tAppleInternal
/Applications\tApplications
/Library\tLibrary
/System/Library/Caches\tSystem/Library/Caches
/System/Library/Assets\tSystem/Library/Assets
/System/Library/PreinstalledAssets\tSystem/Library/PreinstalledAssets
/System/Library/AssetsV2\tSystem/Library/AssetsV2
/System/Library/PreinstalledAssetsV2\tSystem/Library/PreinstalledAssetsV2
/System/Library/CoreServices/CoreTypes.bundle/Contents/Library\tSystem/Library/CoreServices/CoreTypes.bundle/Contents/Library
/System/Library/Speech\tSystem/Library/Speech
/Users\tUsers
/Volumes\tVolumes
/cores\tcores
/opt\topt
/private\tprivate
/usr/local\tusr/local
/usr/libexec/cups\tusr/libexec/cups
/usr/share/snmp\tusr/share/snmp
";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p =
                std::env::temp_dir().join(format!("duckdb-mtree-fl-{}-{tag}", std::process::id()));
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
    fn parses_the_catalina_list() {
        let l = parse_firmlinks(CATALINA).unwrap();
        assert_eq!(l.len(), 18);
        assert_eq!(l[1].system_path, "/Applications");
        assert_eq!(l[1].data_path, "Applications");
        assert_eq!(l[1].rel(), b"./Applications");
        assert_eq!(l[15].data_path, "usr/local");
        assert_eq!(l[15].rel(), b"./usr/local");
    }

    /// The exclude file for the system volume of Catalina leaves out the data
    /// volume and every firmlink of the list, because `-x` does not (the two
    /// volumes have the same device number there), and `.fseventsd`.
    #[test]
    fn the_catalina_exclude_file_for_the_system_volume_matches_the_list() {
        let file = include_str!("../mtree_excl_macOS_Catalina_Macintosh_HD.txt");
        let mut expected: Vec<String> = vec!["./.fseventsd".into(), "./System/Volumes/Data".into()];
        expected.extend(
            parse_firmlinks(CATALINA)
                .unwrap()
                .iter()
                .map(|f| format!(".{}", f.system_path)),
        );
        let mut got: Vec<&str> = file.lines().collect();
        let mut want: Vec<&str> = expected.iter().map(String::as_str).collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want);
    }

    #[test]
    fn rejects_malformed_lists() {
        assert!(parse_firmlinks("/onlyonecolumn\n").is_err());
        assert!(parse_firmlinks("relative\tfoo\n").is_err());
        assert!(parse_firmlinks("/a\t/abs\n").is_err());
        assert!(parse_firmlinks("/a\t../up\n").is_err());
        assert!(parse_firmlinks("# comment\n\n").unwrap().is_empty());
    }

    // A symbolic link to a directory is a stand-in for a firmlink: `link/..`
    // is the parent of the target rather than the directory the link is in.
    // (Linux has nothing that behaves exactly like a firmlink.)

    #[test]
    fn dotdot_test_tells_the_stand_in_from_a_plain_directory() {
        let t = TempDir::new("dotdot");
        let x = t.0.join("x");
        fs::create_dir_all(x.join("plain/inner")).unwrap();
        fs::create_dir_all(t.0.join("y/target")).unwrap();
        symlink(t.0.join("y/target"), x.join("link")).unwrap();

        assert!(!dotdot_escapes(&x.join("plain"), &x).unwrap());
        assert!(!dotdot_escapes(&x.join("plain/inner"), &x.join("plain")).unwrap());
        assert!(dotdot_escapes(&x.join("link"), &x).unwrap());
        assert!(dotdot_escapes(&x.join("nope"), &x).is_err());
    }

    #[test]
    fn finds_the_first_firmlink_on_a_path() {
        let t = TempDir::new("onpath");
        let x = t.0.join("x");
        fs::create_dir_all(x.join("plain/inner")).unwrap();
        fs::create_dir_all(t.0.join("y/target/deep")).unwrap();
        symlink(t.0.join("y/target"), x.join("plain/link")).unwrap();
        fs::write(x.join("plain/file"), "").unwrap();

        assert_eq!(firmlink_on_path(&x, b"./plain/inner"), None);
        assert_eq!(
            firmlink_on_path(&x, b"./plain/link/deep"),
            Some(b"./plain/link".to_vec())
        );
        assert_eq!(
            firmlink_on_path(&x, b"./plain/link"),
            Some(b"./plain/link".to_vec())
        );
        assert_eq!(firmlink_on_path(&x, b"./plain/file"), None);
        assert_eq!(firmlink_on_path(&x, b"./missing"), None);
    }

    #[test]
    fn reconcile_compares_with_the_list() {
        let t = TempDir::new("reconcile");
        for d in ["a", "b", "c"] {
            fs::create_dir_all(t.0.join(d)).unwrap();
        }
        let listed = parse_firmlinks("/a\ta\n/b\tb\n/gone\tgone\n").unwrap();
        let r = reconcile(&t.0, &[b"./a".to_vec(), b"./c".to_vec()], &listed);
        assert_eq!(r.agreed, vec![b"./a".to_vec()]);
        assert_eq!(r.detected_only, vec![b"./c".to_vec()]);
        // `gone` is listed but does not exist here, so it is not reported.
        assert_eq!(r.listed_only, vec![b"./b".to_vec()]);
        assert!(!r.is_exact());
        assert!(reconcile(&t.0, &[b"./a".to_vec(), b"./b".to_vec()], &listed).is_exact());
    }

    // ---- check ----

    /// A data-volume report in the shape mtree makes it, with the walk gone
    /// wrong: `usr` holds `standalone`, which the data volume does not have.
    const REPORT_WRONG: &str = "\
#\t   user: erikn
#\t   tree: /System/Volumes/Data
#\t   date: Sat Dec 12 20:13:20 2026

# .
/set type=file
.               type=dir
    .TempReceipt.bom
# ./Applications
Applications    type=dir
    Safari.app
..

# ./Library
Library         type=dir
    foo
..

# ./usr
usr             type=dir
# ./usr/local
local           type=dir
    tool
..

# ./usr/standalone
standalone      type=dir
    boot
..

..

..
";

    /// The same volume as it should look when every firmlink is left out.
    const REPORT_CLEAN: &str = "\
#\t   tree: /System/Volumes/Data
# .
/set type=file
.               type=dir
    .TempReceipt.bom
# ./sw
sw              type=dir
    thing
..

..
";

    fn list() -> Vec<Firmlink> {
        parse_firmlinks(CATALINA).unwrap()
    }

    #[test]
    fn a_report_with_system_volume_content_is_wrong() {
        let parsed = parse(REPORT_WRONG).unwrap();
        let r = check(&parsed, &list(), false);
        assert!(r.applicable);
        assert_eq!(r.verdict(), Verdict::Wrong);
        assert_eq!(r.tree.as_deref(), Some("/System/Volumes/Data"));

        let present: Vec<&str> = r.present.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(present, ["Applications", "Library", "usr/local"]);

        let a = r.first_affected.as_ref().unwrap();
        assert_eq!(a.after, "Applications");
        assert_eq!(a.entries_after, 7); // `Library` and the six entries after it

        assert_eq!(r.intruders.len(), 1);
        assert_eq!(r.intruders[0].path, "usr/standalone");
        assert_eq!(r.intruders[0].below, 1); // usr/standalone/boot
        assert_eq!(r.intruder_entries(), 2);

        let text = r.to_string();
        assert!(text.contains("WRONG"), "{text}");
        assert!(text.contains("usr/standalone"), "{text}");
    }

    #[test]
    fn firmlinks_without_intruders_are_only_possibly_affected() {
        let text = REPORT_WRONG.replace(
            "# ./usr/standalone\nstandalone      type=dir\n    boot\n..\n\n",
            "",
        );
        let parsed = parse(&text).unwrap();
        let r = check(&parsed, &list(), false);
        assert!(r.intruders.is_empty());
        assert_eq!(r.verdict(), Verdict::PossiblyAffected);
    }

    #[test]
    fn a_report_without_firmlinks_is_clean() {
        let parsed = parse(REPORT_CLEAN).unwrap();
        let r = check(&parsed, &list(), false);
        assert_eq!(r.verdict(), Verdict::Clean);
        assert!(r.present.is_empty());
        assert!(r.to_string().contains("OK"));
    }

    #[test]
    fn other_trees_are_not_checked_unless_asked() {
        let other = REPORT_WRONG.replace("/System/Volumes/Data", "/Users");
        let parsed = parse(&other).unwrap();
        let r = check(&parsed, &list(), false);
        assert_eq!(r.verdict(), Verdict::NotApplicable);
        assert_eq!(r.tree.as_deref(), Some("/Users"));
        assert!(r.present.is_empty() && r.intruders.is_empty());
        assert!(r.to_string().contains("Not checked"));
        assert_eq!(check(&parsed, &list(), true).verdict(), Verdict::Wrong);
    }

    /// A report of `/` that went into the data volume, like a real one made with
    /// `-x` on a machine where `/` and the data volume share a device number: the
    /// directory `System` of the data volume holds what `/System` holds.
    const REPORT_ROOT_WALKED_DATA: &str = "\
#\t   tree: /
# .
/set type=file
.               type=dir
# ./System
System          type=dir
# ./System/Library
Library         type=dir
# ./System/Library/Foo
Foo             type=dir
..
..
# ./System/Volumes
Volumes         type=dir
# ./System/Volumes/Data
Data            type=dir
# ./System/Volumes/Data/System
System          type=dir
# ./System/Volumes/Data/System/Library
Library         type=dir
..
..
..
..
..
..
";

    #[test]
    fn a_report_of_the_system_volume_that_walked_the_data_volume_is_wrong() {
        let parsed = parse(REPORT_ROOT_WALKED_DATA).unwrap();
        let r = check(&parsed, &list(), false);
        assert!(r.system_volume && !r.applicable);
        // Data itself is the mount point; `System` and `System/Library` are below it.
        assert_eq!(r.data_walked.as_ref().map(|w| w.entries), Some(2));
        assert_eq!(r.verdict(), Verdict::Wrong);
        assert!(r.to_string().contains("WRONG"), "{r}");
    }

    #[test]
    fn a_report_of_the_system_volume_without_the_data_volume_is_clean() {
        let text = REPORT_ROOT_WALKED_DATA
            .lines()
            .take_while(|l| !l.starts_with("# ./System/Volumes/Data/System"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n..\n..\n..\n";
        let r = check(&parse(&text).unwrap(), &list(), false);
        assert!(r.system_volume && r.data_walked.is_none(), "{r}");
        assert_eq!(r.verdict(), Verdict::Clean);
        assert!(r.to_string().contains("OK"), "{r}");
    }

    #[test]
    fn a_report_of_the_system_volume_is_checked_as_the_data_volume_only_if_asked() {
        let parsed = parse(REPORT_ROOT_WALKED_DATA).unwrap();
        let r = check(&parsed, &list(), true);
        assert!(!r.system_volume && r.applicable);
    }

    #[test]
    fn a_report_without_a_tree_line_needs_assume_data() {
        let no_header = REPORT_WRONG.replace("#\t   tree: /System/Volumes/Data\n", "");
        let parsed = parse(&no_header).unwrap();
        assert_eq!(
            check(&parsed, &list(), false).verdict(),
            Verdict::NotApplicable
        );
        assert_eq!(check(&parsed, &list(), true).verdict(), Verdict::Wrong);
    }

    /// What mtree writes when it meets a loop: `Data` is the volume's own root,
    /// printed without a `..` of its own. The directories that follow are
    /// siblings of `Volumes`, not of `Data`.
    const REPORT_LOOP: &str = "\
#\t   tree: /System/Volumes/Data
# .
/set type=file
.               type=dir
# ./System
System          type=dir
# ./System/Volumes
Volumes         type=dir
Data            type=dir
# ./System/Volumes
..

# ./System/iOSSupport
iOSSupport      type=dir
# ./System/iOSSupport
..

# ./System
..

# ./Users
Users           type=dir
    .localized
# ./Users
..

# ./usr
usr             type=dir
# ./usr/local
local           type=dir
# ./usr/local
..

# ./usr/standalone
standalone      type=dir
# ./usr/standalone
..

# ./usr
..

..
";

    #[test]
    fn the_check_finds_firmlinks_after_a_loop() {
        let r = check(&parse(REPORT_LOOP).unwrap(), &list(), false);
        let present: Vec<&str> = r.present.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(present, ["Users", "usr/local"]);
        let intruders: Vec<&str> = r.intruders.iter().map(|i| i.path.as_str()).collect();
        // `System/Volumes` and `System/iOSSupport` do not belong under `System`
        // on a data volume, and `usr/standalone` does not belong under `usr`.
        assert_eq!(
            intruders,
            ["System/Volumes", "System/iOSSupport", "usr/standalone"]
        );
        assert_eq!(r.verdict(), Verdict::Wrong);
    }

    /// The report that `mtree-segments` makes of the main segment: the
    /// firmlinks are not in it, and the directories that lead to them are empty.
    #[test]
    fn a_report_of_the_main_segment_is_clean() {
        let text = "\
#\t   tree: /System/Volumes/Data
# .
/set type=file
.               type=dir
    .DS_Store
System          type=dir
Library         type=dir
..
..
usr             type=dir
libexec         type=dir
..
share           type=dir
..
..
..
";
        let r = check(&parse(text).unwrap(), &list(), false);
        assert!(r.present.is_empty() && r.intruders.is_empty(), "{r}");
        assert_eq!(r.verdict(), Verdict::Clean);
    }

    #[test]
    fn a_firmlink_that_ends_the_report_leaves_nothing_affected() {
        let text = "\
#\t   tree: /System/Volumes/Data
# .
/set type=file
.               type=dir
Applications    type=dir
    Safari.app
..

..
";
        let r = check(&parse(text).unwrap(), &list(), false);
        assert_eq!(r.present.len(), 1);
        assert!(r.first_affected.is_none());
        assert_eq!(r.verdict(), Verdict::Clean);
    }
}
