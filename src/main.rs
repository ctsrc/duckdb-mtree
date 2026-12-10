use anyhow::{Context, Result, bail};
use duckdb::{Connection, params};
use std::collections::BTreeMap;
use std::str::FromStr;

const COLUMNS: &str = "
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
    acldigest       BLOB";

#[derive(Default)]
struct Row {
    source_line: u64,
    path: Option<String>,
    entry_type: Option<String>,
    uid: Option<u32>,
    gid: Option<u32>,
    gname: Option<String>,
    mode: Option<u16>,
    nlink: Option<u32>,
    size: Option<u64>,
    flags: Option<String>,
    inode: Option<u64>,
    cksum: Option<u32>,
    mtime_ns: Option<i64>,
    btime_ns: Option<i64>,
    atime_ns: Option<i64>,
    ctime_ns: Option<i64>,
    ptime_ns: Option<i64>,
    md5digest: Option<Vec<u8>>,
    sha1digest: Option<Vec<u8>>,
    ripemd160digest: Option<Vec<u8>>,
    xattrsdigest: Option<Vec<u8>>,
    acldigest: Option<Vec<u8>>,
}

struct Parsed {
    rows: Vec<Row>,
    /// (source_line, kind, raw text) for comments, blank lines, /set and /unset
    meta: Vec<(u64, &'static str, String)>,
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
fn parse_ns(v: &str) -> Result<i64> {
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

fn hex(v: &str) -> Result<Vec<u8>> {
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
fn unvis(s: &str) -> Result<String> {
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

fn build_row(source_line: u64, path: String, kv: &BTreeMap<String, String>) -> Result<Row> {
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
            // Refuse rather than silently drop data.
            other => bail!("keyword {other:?} has no column in mtree_entries"),
        }
    }
    Ok(r)
}

// ---------- parser ----------

fn parse(text: &str) -> Result<Parsed> {
    let physical: Vec<&str> = text.split_terminator('\n').collect();
    let mut defaults: BTreeMap<String, String> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();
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
                for t in toks {
                    let (k, v) = t
                        .split_once('=')
                        .with_context(|| format!("bad /set token {t:?}"))
                        .with_context(ctx)?;
                    defaults.insert(k.to_string(), v.to_string());
                }
                meta.push((start, "set", raw));
            }
            "/unset" => {
                for t in toks {
                    if t == "all" {
                        defaults.clear();
                    } else {
                        defaults.remove(t);
                    }
                }
                meta.push((start, "unset", raw));
            }
            ".." => {
                if toks.next().is_some() {
                    bail!("line {start}: junk after '..'");
                }
                stack
                    .pop()
                    .with_context(|| "'..' with empty directory stack")
                    .with_context(ctx)?;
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
                let path = if full || stack.is_empty() {
                    name.clone()
                } else {
                    format!("{}/{}", stack.join("/"), name)
                };
                let row = build_row(start, path, &kv).with_context(ctx)?;
                if !full && row.entry_type.as_deref() == Some("dir") {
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

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        bail!("usage: duckdb-mtree <report.mtree|-> <out.duckdb> [parquet-stage-path]");
    }
    let stage_path = args
        .get(2)
        .map(String::as_str)
        .unwrap_or("mtree_staged.parquet");

    let bytes = if args[0] == "-" {
        let mut v = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut v)?;
        v
    } else {
        std::fs::read(&args[0]).with_context(|| format!("reading {}", args[0]))?
    };
    let text = String::from_utf8(bytes).context("report is not valid UTF-8")?;
    let parsed = parse(&text)?;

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
                    r.acldigest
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
    let db = Connection::open(&args[1])?;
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

    println!(
        "loaded {} entries, {} non-entry lines",
        parsed.rows.len(),
        parsed.meta.len()
    );
    Ok(())
}
