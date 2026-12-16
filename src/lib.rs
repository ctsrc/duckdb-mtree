use anyhow::{Context, Result, bail};
use duckdb::{AccessMode, Config, Connection, params};
use std::collections::BTreeMap;
use std::io::Write;
use std::str::FromStr;

#[cfg(test)]
mod tests;

pub mod disallowed;
pub mod firmlinks;
pub mod segments;

pub const COLUMNS: &str = "
    source_line     UBIGINT NOT NULL,
    path            VARCHAR,
    entry_type      VARCHAR,
    uid             UINTEGER,
    gid             UINTEGER,
    gname           VARCHAR,
    mode            USMALLINT,
    nlink           UINTEGER,
    size            UBIGINT,
    flags           VARCHAR,
    inode           UBIGINT,
    cksum           UINTEGER,
    mtime_ns        BIGINT,
    btime_ns        BIGINT,
    atime_ns        BIGINT,
    ctime_ns        BIGINT,
    ptime_ns        BIGINT,
    md5digest       BLOB,
    sha1digest      BLOB,
    ripemd160digest BLOB,
    xattrsdigest    BLOB,
    acldigest       BLOB,
    link            VARCHAR";

#[derive(Debug, Default, PartialEq)]
pub struct Row {
    pub source_line: u64,
    pub path: Option<String>,
    pub entry_type: Option<String>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub gname: Option<String>,
    pub mode: Option<u16>,
    pub nlink: Option<u32>,
    pub size: Option<u64>,
    pub flags: Option<String>,
    pub inode: Option<u64>,
    pub cksum: Option<u32>,
    pub mtime_ns: Option<i64>,
    pub btime_ns: Option<i64>,
    pub atime_ns: Option<i64>,
    pub ctime_ns: Option<i64>,
    pub ptime_ns: Option<i64>,
    pub md5digest: Option<Vec<u8>>,
    pub sha1digest: Option<Vec<u8>>,
    pub ripemd160digest: Option<Vec<u8>>,
    pub xattrsdigest: Option<Vec<u8>>,
    pub acldigest: Option<Vec<u8>>,
    /// The target of a symbolic link (`link=`), decoded.
    pub link: Option<String>,
}

#[derive(Debug)]
pub struct Parsed {
    pub rows: Vec<Row>,
    /// (source_line, kind, raw text) for comments, blank lines, /set and /unset
    pub meta: Vec<(u64, &'static str, String)>,
}

// ---------- field decoding ----------

fn num<T: FromStr>(k: &str, v: &str) -> Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    v.parse::<T>()
        .with_context(|| format!("bad value for {k}: {v:?}"))
}

/// "sec.nsec" -> nanoseconds since epoch. mtree prints tv_sec and tv_nsec
/// separately (nsec is always non-negative), so value = sec * 1e9 + nsec.
pub fn parse_ns(v: &str) -> Result<i64> {
    let (s, f) = v.split_once('.').unwrap_or((v, ""));
    if f.len() > 9 || !f.bytes().all(|b| b.is_ascii_digit()) {
        bail!("bad fractional seconds in {v:?}");
    }
    let secs: i64 = s.parse().with_context(|| format!("bad seconds in {v:?}"))?;
    let frac: i64 = if f.is_empty() {
        0
    } else {
        format!("{f:0<9}").parse()?
    };
    secs.checked_mul(1_000_000_000)
        .and_then(|x| x.checked_add(frac))
        .with_context(|| format!("timestamp overflow: {v:?}"))
}

pub fn hex(v: &str) -> Result<Vec<u8>> {
    if !v.len().is_multiple_of(2) {
        bail!("odd-length hex digest {v:?}");
    }
    (0..v.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&v[i..i + 2], 16).with_context(|| format!("bad hex {v:?}")))
        .collect()
}

fn digest_or_none(v: &str) -> Result<Option<Vec<u8>>> {
    if v == "none" {
        Ok(None)
    } else {
        hex(v).map(Some)
    }
}

/// Decode BSD vis(3) escapes as emitted by mtree for names.
pub fn unvis(s: &str) -> Result<String> {
    fn ctl(x: u8) -> u8 {
        if x == b'?' { 0x7f } else { x & 0x1f }
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 1;
        let c = *b.get(i).context("dangling backslash in name")?;
        match c {
            b'0'..=b'7' => {
                let (mut v, mut n) = (0u32, 0);
                while n < 3 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                    v = v * 8 + (b[i] - b'0') as u32;
                    i += 1;
                    n += 1;
                }
                if v > 255 {
                    bail!("octal escape out of range in {s:?}");
                }
                out.push(v as u8);
            }
            b'M' => match (b.get(i + 1), b.get(i + 2)) {
                (Some(&b'-'), Some(&x)) => {
                    out.push(x | 0x80);
                    i += 3;
                }
                (Some(&b'^'), Some(&x)) => {
                    out.push(ctl(x) | 0x80);
                    i += 3;
                }
                _ => bail!("bad \\M escape in {s:?}"),
            },
            b'^' => {
                let x = *b.get(i + 1).context("bad \\^ escape")?;
                out.push(ctl(x));
                i += 2;
            }
            b'$' => i += 1, // vis "hidden" marker, emits nothing
            _ => {
                out.push(match c {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'a' => 0x07,
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    b'v' => 0x0b,
                    b's' => b' ',
                    b'E' => 0x1b,
                    other => other, // includes '\\'
                });
                i += 1;
            }
        }
    }
    String::from_utf8(out).with_context(|| format!("name {s:?} decodes to invalid UTF-8"))
}

// ---------- row construction ----------

pub fn build_row(source_line: u64, path: String, kv: &BTreeMap<String, String>) -> Result<Row> {
    build_row_with(source_line, path, kv, true)
}

/// Like [`build_row`]. With `strict` false, a keyword that has no column is
/// left out instead of being an error, which is only fit for analysis of a
/// report, never for loading one.
fn build_row_with(
    source_line: u64,
    path: String,
    kv: &BTreeMap<String, String>,
    strict: bool,
) -> Result<Row> {
    let mut r = Row {
        source_line,
        path: Some(path),
        ..Default::default()
    };
    for (k, v) in kv {
        match k.as_str() {
            "type" => r.entry_type = Some(v.clone()),
            "uid" => r.uid = Some(num(k, v)?),
            "gid" => r.gid = Some(num(k, v)?),
            "gname" => r.gname = Some(unvis(v)?),
            "mode" => {
                r.mode = Some(
                    u16::from_str_radix(v, 8).with_context(|| format!("bad octal mode {v:?}"))?,
                )
            }
            "nlink" => r.nlink = Some(num(k, v)?),
            "size" => r.size = Some(num(k, v)?),
            "flags" => r.flags = Some(v.clone()), // 'none' is preserved verbatim
            "inode" => r.inode = Some(num(k, v)?),
            "cksum" => r.cksum = Some(num(k, v)?),
            "time" => r.mtime_ns = Some(parse_ns(v)?),
            "btime" => r.btime_ns = Some(parse_ns(v)?),
            "atime" => r.atime_ns = Some(parse_ns(v)?),
            "ctime" => r.ctime_ns = Some(parse_ns(v)?),
            "ptime" => r.ptime_ns = Some(parse_ns(v)?),
            "md5digest" => r.md5digest = Some(hex(v)?),
            "sha1digest" => r.sha1digest = Some(hex(v)?),
            "ripemd160digest" => r.ripemd160digest = Some(hex(v)?),
            "xattrsdigest" => r.xattrsdigest = digest_or_none(v)?,
            "acldigest" => r.acldigest = digest_or_none(v)?,
            "link" => r.link = Some(unvis(v)?),
            // Refuse rather than silently drop data.
            other if strict => bail!("keyword {other:?} has no column in mtree_entries"),
            _ => {}
        }
    }
    Ok(r)
}

// ---------- directory stack ----------

/// The directories opened so far while reading a report.
///
/// mtree closes each directory it opens with `..`, except that it prints a
/// directory it recognises as a loop without one. That happens when the data
/// volume of macOS is reached again from inside the system volume, through
/// `System/Volumes/Data`. Counting `..` lines alone, every path after that
/// would be one level too deep.
///
/// mtree also writes the real path of each directory in a `# ./a/b` comment,
/// before the directory and again before its `..`. A comment that names a
/// directory the stack already holds, with something extra on top of it, drops
/// what is extra. A comment that does not fit is ignored, so a comment of
/// someone's own cannot move anything.
///
/// [`parse`] and the exporter both use this, which keeps the paths the parser
/// stores and the names the exporter takes off them in step.
#[derive(Clone, Debug, Default)]
struct DirStack {
    names: Vec<String>,
    /// The components, `.` first, of the last `# ./a/b` comment not yet used.
    pending: Option<Vec<String>>,
}

impl DirStack {
    /// A comment line, as written in the report.
    fn note_comment(&mut self, text: &str) {
        let t = text.trim().trim_start_matches('#').trim();
        if t == "." || t.starts_with("./") {
            self.pending = Some(t.split('/').map(str::to_string).collect());
        }
    }

    /// Before an entry that is a directory named `name`: the comment before it
    /// names the directory itself, so what the stack holds must start with
    /// everything but the last component.
    fn before_dir(&mut self, name: &str) {
        if let Some(mut c) = self.pending.take()
            && c.pop().as_deref() == Some(name)
            && self.names.starts_with(&c)
        {
            self.names.truncate(c.len());
        }
    }

    /// Before an entry that is not a directory.
    fn before_file(&mut self) {
        self.pending = None;
    }

    /// On `..`: the comment before it names the directory being closed.
    /// Returns false if no directory is open.
    fn close(&mut self) -> bool {
        if let Some(c) = self.pending.take()
            && self.names.starts_with(&c)
        {
            self.names.truncate(c.len());
        }
        self.names.pop().is_some()
    }

    fn path(&self, name: &str) -> String {
        if self.names.is_empty() {
            name.to_string()
        } else {
            format!("{}/{name}", self.names.join("/"))
        }
    }

    fn push(&mut self, name: String) {
        self.names.push(name);
    }
}

// ---------- parser ----------

/// Apply the `key=value` tokens of a `/set` line to the current defaults.
fn apply_set<'a>(
    defaults: &mut BTreeMap<String, String>,
    toks: impl Iterator<Item = &'a str>,
) -> Result<()> {
    for t in toks {
        let (k, v) = t
            .split_once('=')
            .with_context(|| format!("bad /set token {t:?}"))?;
        defaults.insert(k.to_string(), v.to_string());
    }
    Ok(())
}

/// Apply the keyword tokens of an `/unset` line to the current defaults.
fn apply_unset<'a>(defaults: &mut BTreeMap<String, String>, toks: impl Iterator<Item = &'a str>) {
    for t in toks {
        if t == "all" {
            defaults.clear();
        } else {
            defaults.remove(t);
        }
    }
}

/// Parse a report so that it can be loaded: every keyword must have a column.
///
/// # Errors
///
/// Fails on a line that does not parse, and on a keyword without a column.
pub fn parse(text: &str) -> Result<Parsed> {
    parse_with(text, true)
}

/// Parse a report for analysis only. Keywords that have no column, such as
/// `link`, are ignored, so the result must not be loaded into a database.
///
/// # Errors
///
/// Fails on a line that does not parse.
pub fn parse_lenient(text: &str) -> Result<Parsed> {
    parse_with(text, false)
}

fn parse_with(text: &str, strict: bool) -> Result<Parsed> {
    let physical: Vec<&str> = text.split_terminator('\n').collect();
    let mut defaults: BTreeMap<String, String> = BTreeMap::new();
    let mut stack = DirStack::default();
    let mut rows = Vec::new();
    let mut meta = Vec::new();
    let mut i = 0;

    while i < physical.len() {
        let first_idx = i;
        let start = (i + 1) as u64;
        let line = physical[i];
        i += 1;

        let trimmed = line.trim();
        if trimmed.is_empty() {
            meta.push((start, "blank", line.to_string()));
            continue;
        }
        if trimmed.starts_with('#') {
            stack.note_comment(line);
            meta.push((start, "comment", line.to_string()));
            continue;
        }

        // Join backslash-continued lines.
        let mut logical = line.to_string();
        while logical.trim_end().ends_with('\\') {
            let n = logical.trim_end().len() - 1;
            logical.truncate(n);
            logical.push(' ');
            if i >= physical.len() {
                bail!("line {start}: continuation at end of file");
            }
            logical.push_str(physical[i]);
            i += 1;
        }
        let raw = physical[first_idx..i].join("\n");

        let mut toks = logical.split_ascii_whitespace();
        let first = toks.next().unwrap();
        let ctx = || format!("line {start}");

        match first {
            "/set" => {
                apply_set(&mut defaults, toks).with_context(ctx)?;
                meta.push((start, "set", raw));
            }
            "/unset" => {
                apply_unset(&mut defaults, toks);
                meta.push((start, "unset", raw));
            }
            ".." => {
                if toks.next().is_some() {
                    bail!("line {start}: junk after '..'");
                }
                if !stack.close() {
                    bail!("line {start}: '..' with empty directory stack");
                }
                rows.push(Row {
                    source_line: start,
                    ..Default::default()
                });
            }
            _ => {
                let name = unvis(first).with_context(ctx)?;
                let mut kv = defaults.clone();
                for t in toks {
                    let (k, v) = t
                        .split_once('=')
                        .with_context(|| format!("keyword {t:?} has no value"))
                        .with_context(ctx)?;
                    kv.insert(k.to_string(), v.to_string());
                }
                // A name containing '/' is a full path and doesn't touch the stack.
                let full = name.contains('/');
                let is_dir = kv.get("type").map(String::as_str) == Some("dir");
                if !full {
                    if is_dir {
                        stack.before_dir(&name);
                    } else {
                        stack.before_file();
                    }
                }
                let path = if full {
                    name.clone()
                } else {
                    stack.path(&name)
                };
                let row = build_row_with(start, path, &kv, strict).with_context(ctx)?;
                if !full && is_dir {
                    stack.push(name);
                }
                rows.push(row);
            }
        }
    }
    Ok(Parsed { rows, meta })
}

// ---------- DuckDB loading ----------

fn sql_str(s: &str) -> String {
    s.replace('\'', "''")
}

/// Write the parsed rows to `db_path`, using `stage_path` as the intermediate
/// Parquet file.
pub fn load(parsed: &Parsed, db_path: &str, stage_path: &str) -> Result<()> {
    // 1. Stage rows in an in-memory DB and dump them to Parquet.
    {
        let mem = Connection::open_in_memory()?;
        mem.execute_batch(&format!("CREATE TABLE stage ({COLUMNS});"))?;
        {
            let mut app = mem.appender("stage")?;
            for r in &parsed.rows {
                app.append_row(params![
                    r.source_line,
                    r.path,
                    r.entry_type,
                    r.uid,
                    r.gid,
                    r.gname,
                    r.mode,
                    r.nlink,
                    r.size,
                    r.flags,
                    r.inode,
                    r.cksum,
                    r.mtime_ns,
                    r.btime_ns,
                    r.atime_ns,
                    r.ctime_ns,
                    r.ptime_ns,
                    r.md5digest,
                    r.sha1digest,
                    r.ripemd160digest,
                    r.xattrsdigest,
                    r.acldigest,
                    r.link
                ])?;
            }
            app.flush()?;
        }
        mem.execute_batch(&format!(
            "COPY stage TO '{}' (FORMAT parquet);",
            sql_str(stage_path)
        ))?;
    }

    // 2. Run the requested SQL against the target database.
    let db = Connection::open(db_path)?;
    db.execute_batch(&format!(
        "CREATE TABLE mtree_entries ({COLUMNS});

         CREATE TEMP TABLE staged_entries AS
         SELECT * FROM read_parquet('{p}');

         SET preserve_insertion_order = true;

         INSERT INTO mtree_entries
         SELECT *
         FROM staged_entries
         ORDER BY sha1digest ASC NULLS LAST,
                  path ASC NULLS LAST,
                  source_line ASC;",
        p = sql_str(stage_path)
    ))?;

    // 3. Everything that isn't an entry (header, comments, /set, blanks).
    db.execute_batch(
        "CREATE TABLE mtree_lines (
             source_line UBIGINT NOT NULL,
             kind        VARCHAR NOT NULL,  -- comment | blank | set | unset
             text        VARCHAR NOT NULL
         );",
    )?;
    {
        let mut app = db.appender("mtree_lines")?;
        for (n, kind, text) in &parsed.meta {
            app.append_row(params![*n, *kind, text])?;
        }
        app.flush()?;
    }

    Ok(())
}

// ---------- mtree text output ----------
//
// The inverse of `parse`: turn rows and non-entry lines back into the text
// format that mtree(8) prints. Entry lines are regenerated rather than stored,
// following the layout of the macOS mtree used to produce the sample reports:
//
//   * a name column padded to 15 characters (files indented 4, directories 0),
//     with names longer than that followed by an immediate line break,
//   * keywords wrapped with ` \` before they would pass column 77 (this is the
//     `output()` routine from BSD mtree's create.c, including its habit of
//     advancing the column by `len + 2` per keyword),
//   * continuation lines indented 15 spaces,
//   * only keywords that differ from the `/set` defaults in effect.

/// Column at which the keyword list starts, and the width of the name column.
const INDENT_NAME_LEN: usize = 15;
/// mtree wraps keywords once they would reach `MAX_LINE_LEN - 3`.
const MAX_LINE_LEN: usize = 80;

/// Nanoseconds since the epoch -> "sec.nsec" with a 9-digit fraction.
/// Inverse of [`parse_ns`].
pub fn format_ns(ns: i64) -> String {
    format!(
        "{}.{:09}",
        ns.div_euclid(1_000_000_000),
        ns.rem_euclid(1_000_000_000)
    )
}

/// Octal with a leading zero, like mtree's `%#o`.
pub fn format_mode(mode: u16) -> String {
    if mode == 0 {
        "0".to_string()
    } else {
        format!("0{mode:o}")
    }
}

/// Lowercase hex. Inverse of [`hex`].
pub fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Encode a name the way mtree prints it: printable ASCII is kept as is;
/// everything else (control characters, every byte of non-ASCII UTF-8, space,
/// tab, newline, backslash, `#`, and the glob characters `*`, `?` and `[`)
/// becomes a three-digit octal escape. `]` is kept. Inverse of [`unvis`].
///
/// `*` and `[` are confirmed by a report of a whole volume, where they are
/// escaped anywhere in a name and `]` never is. `?` belongs to the same group
/// in mtree but does not occur in that report.
pub fn vis_name(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b' ' | b'\t' | b'\n' | b'\\' | b'#' | b'*' | b'?' | b'[' => {
                out.push_str(&format!("\\{b:03o}"));
            }
            0x21..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\{b:03o}")),
        }
    }
    out
}

/// Join backslash-continued physical lines the same way [`parse`] does.
fn join_continuations(raw: &str) -> String {
    let mut lines = raw.split('\n');
    let mut logical = lines.next().unwrap_or("").to_string();
    while logical.trim_end().ends_with('\\') {
        let n = logical.trim_end().len() - 1;
        logical.truncate(n);
        logical.push(' ');
        match lines.next() {
            Some(l) => logical.push_str(l),
            None => break,
        }
    }
    logical
}

/// `Some(value)` if the row has a value that differs from the default.
fn changed<'a, T: PartialEq>(row: &'a Option<T>, def: &Option<T>) -> Option<&'a T> {
    match row {
        Some(v) if row != def => Some(v),
        _ => None,
    }
}

/// `xattrsdigest` and `acldigest` may be the literal `none`, which is stored
/// as NULL, so a NULL under a non-NULL default has to be written back as `none`.
fn digest_keyword(kw: &mut Vec<String>, key: &str, row: &Option<Vec<u8>>, def: &Option<Vec<u8>>) {
    match (row, def) {
        (Some(v), _) if row != def => kw.push(format!("{key}={}", hex_encode(v))),
        (None, Some(_)) => kw.push(format!("{key}=none")),
        _ => {}
    }
}

/// The `key=value` words of an entry, in mtree's order, leaving out everything
/// that equals the current `/set` defaults (`def`).
///
/// The order of the keywords in mtree's entries is confirmed by 228,665
/// entries of macOS Catalina (the 18 segment reports of a data volume, made
/// with `-K cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,
/// ptime,inode,xattrsdigest,acldigest,type`), where no two keywords ever came
/// in both orders:
///
/// type, uid, gname, gid, mode, nlink, size, time, cksum | link, md5digest,
/// sha1digest, ripemd160digest, flags, btime, atime, ctime, ptime,
/// xattrsdigest, inode, acldigest
///
/// (`cksum` and `link` are never both in an entry.) Note that this is not the
/// order of the `/set` line, which has `flags`, `xattrsdigest` and `acldigest`
/// right after `nlink`. An earlier version took the order of `xattrsdigest` and
/// `acldigest` from the `/set` line; it was wrong, and showed as a report that
/// did not render back to itself, because the line wraps elsewhere.
fn keywords(r: &Row, def: &Row) -> Vec<String> {
    let mut kw = Vec::new();
    if let Some(v) = changed(&r.entry_type, &def.entry_type) {
        kw.push(format!("type={v}"));
    }
    if let Some(v) = changed(&r.uid, &def.uid) {
        kw.push(format!("uid={v}"));
    }
    if let Some(v) = changed(&r.gname, &def.gname) {
        kw.push(format!("gname={}", vis_name(v)));
    }
    if let Some(v) = changed(&r.gid, &def.gid) {
        kw.push(format!("gid={v}"));
    }
    if let Some(v) = changed(&r.mode, &def.mode) {
        kw.push(format!("mode={}", format_mode(*v)));
    }
    if let Some(v) = changed(&r.nlink, &def.nlink) {
        kw.push(format!("nlink={v}"));
    }
    if let Some(v) = changed(&r.size, &def.size) {
        kw.push(format!("size={v}"));
    }
    if let Some(v) = changed(&r.mtime_ns, &def.mtime_ns) {
        kw.push(format!("time={}", format_ns(*v)));
    }
    if let Some(v) = changed(&r.cksum, &def.cksum) {
        kw.push(format!("cksum={v}"));
    }
    if let Some(v) = changed(&r.md5digest, &def.md5digest) {
        kw.push(format!("md5digest={}", hex_encode(v)));
    }
    if let Some(v) = changed(&r.sha1digest, &def.sha1digest) {
        kw.push(format!("sha1digest={}", hex_encode(v)));
    }
    if let Some(v) = changed(&r.ripemd160digest, &def.ripemd160digest) {
        kw.push(format!("ripemd160digest={}", hex_encode(v)));
    }
    if let Some(v) = changed(&r.link, &def.link) {
        kw.push(format!("link={}", vis_name(v)));
    }
    if let Some(v) = changed(&r.flags, &def.flags) {
        kw.push(format!("flags={v}"));
    }
    if let Some(v) = changed(&r.btime_ns, &def.btime_ns) {
        kw.push(format!("btime={}", format_ns(*v)));
    }
    if let Some(v) = changed(&r.atime_ns, &def.atime_ns) {
        kw.push(format!("atime={}", format_ns(*v)));
    }
    if let Some(v) = changed(&r.ctime_ns, &def.ctime_ns) {
        kw.push(format!("ctime={}", format_ns(*v)));
    }
    if let Some(v) = changed(&r.ptime_ns, &def.ptime_ns) {
        kw.push(format!("ptime={}", format_ns(*v)));
    }
    digest_keyword(&mut kw, "xattrsdigest", &r.xattrsdigest, &def.xattrsdigest);
    if let Some(v) = changed(&r.inode, &def.inode) {
        kw.push(format!("inode={v}"));
    }
    digest_keyword(&mut kw, "acldigest", &r.acldigest, &def.acldigest);
    kw
}

/// Lay out one entry line (plus continuation lines), newline-terminated.
/// `name` must already be vis-encoded.
fn layout_entry(indent: usize, name: &str, kws: &[String]) -> String {
    let mut out = " ".repeat(indent);
    out.push_str(name);
    let mut offset = indent + name.len();
    if offset > INDENT_NAME_LEN {
        // Name too long for the name column: the first keyword wraps.
        offset = MAX_LINE_LEN;
    } else {
        out.push_str(&" ".repeat(INDENT_NAME_LEN - offset));
        offset = INDENT_NAME_LEN;
    }
    for kw in kws {
        if offset + kw.len() > MAX_LINE_LEN - 3 {
            out.push_str(" \\\n");
            out.push_str(&" ".repeat(INDENT_NAME_LEN));
            offset = INDENT_NAME_LEN;
        }
        out.push(' ');
        out.push_str(kw);
        offset += kw.len() + 2;
    }
    out.push('\n');
    out
}

/// Replays an mtree report in source order and writes it as text. It keeps the
/// same state as [`parse`] (the `/set` defaults and the directory stack) so it
/// can undo what parsing resolved: relative names, and keywords that were
/// inherited from `/set`.
struct Renderer<W: Write> {
    out: W,
    defaults: BTreeMap<String, String>,
    /// `defaults` decoded into a Row; rebuilt lazily after a `/set` or `/unset`.
    default_row: Option<Row>,
    stack: DirStack,
}

impl<W: Write> Renderer<W> {
    fn new(out: W) -> Self {
        Renderer {
            out,
            defaults: BTreeMap::new(),
            default_row: None,
            stack: DirStack::default(),
        }
    }

    /// A comment, blank line, `/set` or `/unset`. Written back verbatim.
    fn meta(&mut self, kind: &str, text: &str) -> Result<()> {
        if kind == "comment" {
            self.stack.note_comment(text);
        }
        if kind == "set" || kind == "unset" {
            let logical = join_continuations(text);
            let mut toks = logical.split_ascii_whitespace();
            toks.next(); // the directive itself
            if kind == "set" {
                apply_set(&mut self.defaults, toks)?;
            } else {
                apply_unset(&mut self.defaults, toks);
            }
            self.default_row = None;
        }
        writeln!(self.out, "{text}")?;
        Ok(())
    }

    /// Split a stored path back into the name as written in the report, and
    /// whether that name was a full path (contained a '/').
    ///
    /// This does what [`parse`] did on the way in, so that when the stack has
    /// to be put right from a comment first, it is put right the same way.
    fn split_name(&mut self, path: &str, is_dir: bool) -> (String, bool) {
        let nested = |names: &[String]| -> Option<String> {
            if names.is_empty() {
                return None;
            }
            let prefix = names.join("/");
            path.strip_prefix(prefix.as_str())
                .and_then(|r| r.strip_prefix('/'))
                .filter(|rest| !rest.contains('/'))
                .map(str::to_string)
        };
        if self.stack.pending.is_some() {
            let mut trial = self.stack.clone();
            if is_dir {
                trial.before_dir(path.rsplit('/').next().unwrap_or(path));
            } else {
                trial.before_file();
            }
            if let Some(name) = nested(&trial.names) {
                self.stack = trial;
                return (name, false);
            }
            // Not a name relative to the stack. If it is a plain name, the
            // stack was at the top level.
            if !path.contains('/') {
                self.stack = trial;
                return (path.to_string(), false);
            }
            return (path.to_string(), true);
        }
        if let Some(name) = nested(&self.stack.names) {
            return (name, false);
        }
        (path.to_string(), path.contains('/'))
    }

    /// An entry row, or a `..` row (a row without a path).
    fn entry(&mut self, row: &Row) -> Result<()> {
        let Some(path) = row.path.as_deref() else {
            self.stack.close();
            writeln!(self.out, "..")?;
            return Ok(());
        };
        if self.default_row.is_none() {
            self.default_row = Some(
                build_row(0, String::new(), &self.defaults)
                    .context("cannot decode /set defaults")?,
            );
        }
        let kws = keywords(row, self.default_row.as_ref().unwrap());
        let is_dir = row.entry_type.as_deref() == Some("dir");
        let (name, full) = self.split_name(path, is_dir);
        let indent = if is_dir { 0 } else { 4 };
        self.out
            .write_all(layout_entry(indent, &vis_name(&name), &kws).as_bytes())?;
        if !full && is_dir {
            self.stack.push(name);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.out.flush()?;
        Ok(())
    }
}

/// Render already-parsed data as mtree text, without going through DuckDB.
/// `parsed.rows` and `parsed.meta` must be in source-line order, as `parse`
/// returns them.
pub fn render(parsed: &Parsed) -> Result<String> {
    let (rows, meta) = (&parsed.rows, &parsed.meta);
    let mut buf = Vec::new();
    let mut r = Renderer::new(&mut buf);
    let (mut i, mut j) = (0, 0);
    while i < rows.len() || j < meta.len() {
        let meta_next = match (rows.get(i), meta.get(j)) {
            (Some(row), Some(m)) => m.0 < row.source_line,
            (None, _) => true,
            (_, None) => false,
        };
        if meta_next {
            let (line, kind, text) = &meta[j];
            r.meta(kind, text).with_context(|| format!("line {line}"))?;
            j += 1;
        } else {
            let row = &rows[i];
            r.entry(row)
                .with_context(|| format!("line {}", row.source_line))?;
            i += 1;
        }
    }
    r.finish()?;
    String::from_utf8(buf).context("rendered report is not valid UTF-8")
}

/// Entries and non-entry lines interleaved in source order. Line numbers are
/// unique across both tables, so the join pairs each line with at most one side.
/// `l.kind` is NULL exactly for entry rows (including `..` rows).
const EXPORT_SQL: &str = "
    SELECT COALESCE(e.source_line, l.source_line) AS line,
           l.kind, l.text,
           e.path, e.entry_type, e.uid, e.gid, e.gname, e.mode, e.nlink,
           e.size, e.flags, e.inode, e.cksum,
           e.mtime_ns, e.btime_ns, e.atime_ns, e.ctime_ns, e.ptime_ns,
           e.md5digest, e.sha1digest, e.ripemd160digest,
           e.xattrsdigest, e.acldigest, e.link
    FROM mtree_entries e
    FULL OUTER JOIN mtree_lines l ON e.source_line = l.source_line
    ORDER BY line";

/// Read a database written by [`load`] and write it back out as mtree text.
pub fn export<W: Write>(db_path: &str, out: W) -> Result<()> {
    let config = Config::default().access_mode(AccessMode::ReadOnly)?;
    let db = Connection::open_with_flags(db_path, config)
        .with_context(|| format!("opening {db_path}"))?;
    let mut stmt = db.prepare(EXPORT_SQL)?;
    let mut rows = stmt.query([])?;
    let mut r = Renderer::new(out);
    while let Some(row) = rows.next()? {
        let line: u64 = row.get(0)?;
        let kind: Option<String> = row.get(1)?;
        if let Some(kind) = kind {
            let text: String = row.get(2)?;
            r.meta(&kind, &text)
                .with_context(|| format!("line {line}"))?;
        } else {
            let entry = Row {
                source_line: line,
                path: row.get(3)?,
                entry_type: row.get(4)?,
                uid: row.get(5)?,
                gid: row.get(6)?,
                gname: row.get(7)?,
                mode: row.get(8)?,
                nlink: row.get(9)?,
                size: row.get(10)?,
                flags: row.get(11)?,
                inode: row.get(12)?,
                cksum: row.get(13)?,
                mtime_ns: row.get(14)?,
                btime_ns: row.get(15)?,
                atime_ns: row.get(16)?,
                ctime_ns: row.get(17)?,
                ptime_ns: row.get(18)?,
                md5digest: row.get(19)?,
                sha1digest: row.get(20)?,
                ripemd160digest: row.get(21)?,
                xattrsdigest: row.get(22)?,
                acldigest: row.get(23)?,
                link: row.get(24)?,
            };
            r.entry(&entry).with_context(|| format!("line {line}"))?;
        }
    }
    r.finish()
}

/// [`export`] into a `String`.
pub fn export_to_string(db_path: &str) -> Result<String> {
    let mut buf = Vec::new();
    export(db_path, &mut buf)?;
    String::from_utf8(buf).context("exported report is not valid UTF-8")
}
