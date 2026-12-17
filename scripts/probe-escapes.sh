#!/bin/sh
# probe-escapes.sh: settles two open questions about Apple's mtree
# (W4 and W7 in REMAINING_WORK.md).
#
#   A. Is "?" in a name written as \077, and do names with glob characters
#      (? * [ ] \), spaces, an apostrophe and non-ASCII letters survive
#      import -> export unchanged?                                      (W4)
#   B. Do the exclude lines that mtree-exclude-disallowed-files appends for
#      unreadable files with glob characters in their names really keep mtree
#      from reading them? That needs fnmatch(3) to honour backslash
#      escapes in exclude files.                                         (W7)
#
# Run it from the repository root, as an ordinary user, not as root (root can
# read everything, so nothing would be unreadable). No sudo is needed.
#
#     cargo build --release
#     scripts/probe-escapes.sh
#
# Everything happens in a temporary directory, which is removed at the end
# (KEEP=1 keeps it). Settings, all optional:
#     BIN=target/release   where duckdb-mtree and mtree-exclude-disallowed-files are
#     MTREE=mtree          the mtree to test
#     KEYS=...             the -K list (default: the one of the README)
#
# Exit status: 0 if everything passed, 1 if something failed, 2 if it could not run.

set -u

BIN=${BIN:-target/release}
MTREE=${MTREE:-mtree}
KEYS=${KEYS:-cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type}

die() { printf 'probe-escapes: %s\n' "$*" >&2; exit 2; }

[ "$(id -u)" -ne 0 ] || die "run it as an ordinary user: root can read every file, so nothing would be unreadable"
for p in duckdb-mtree mtree-exclude-disallowed-files; do
    [ -x "$BIN/$p" ] || die "$BIN/$p not found; run 'cargo build --release' in the repository root"
done
command -v "$MTREE" >/dev/null 2>&1 || die "no '$MTREE' in the PATH"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/probe-escapes.XXXXXX") || die "cannot make a temporary directory"
a=$tmp/a
b=$tmp/b

cleanup() {
    # The unreadable directory has to be opened up before it can be removed.
    chmod 700 "$b/ud[1]" 2>/dev/null
    chmod -R u+rwx "$tmp" 2>/dev/null
    if [ -n "${KEEP:-}" ]; then
        printf 'kept: %s\n' "$tmp"
    else
        rm -rf "$tmp"
    fi
}
trap cleanup EXIT
trap 'exit 2' INT TERM

fails=0
result() { # result <label> <ok|FAIL|note> <detail>
    printf '  %-58s %s\n' "$1" "$2${3:+  ($3)}"
    [ "$2" = FAIL ] && fails=$((fails + 1))
    return 0
}

# The names of the entries of a report, as mtree wrote them: the first word of
# every line that starts an entry (not a comment, /set, "..", or a continuation).
names() {
    awk '!/^#/ && !/^\/set/ && !/^ *\.\.$/ && NF && !/^                / { sub(/^ +/, ""); print $1 }' "$1"
}

# ---------------------------------------------------------------------------
printf '\n== A. names with special characters: how mtree writes them, and the roundtrip\n\n'

mkdir "$a" "$a/dir?" || die "cannot make $a"
for n in 'plain' 'q?mark' 'star*' 'br[1]' 'back\slash' 'two  spaces' "it's" 'ünï'; do
    printf x > "$a/$n" || die "cannot make '$n'"
done
printf x > "$a/dir?/inner"

"$MTREE" -c -K "$KEYS" -p "$a" > "$tmp/a.txt" 2> "$tmp/a.err"
status=$?
if [ "$status" -ne 0 ] || [ -s "$tmp/a.err" ]; then
    printf 'mtree failed (status %s):\n' "$status" >&2
    head -5 "$tmp/a.err" >&2
    die "cannot make the report of the test directory"
fi

printf 'The names, as mtree wrote them:\n'
names "$tmp/a.txt" | sed 's/^/    /'
printf '\n'

# A1 is information, not a verdict: whether a different escape matters is
# decided by A2.
shown=$(names "$tmp/a.txt" | grep '^q' | head -1)
if [ "$shown" = 'q\077mark' ]; then
    result "A1  '?' is written as \\077" ok
else
    result "A1  '?' is written as \\077" note "mtree wrote q?mark as '$shown'"
fi

"$BIN/duckdb-mtree" import "$tmp/a.txt" "$tmp/a.duckdb" "$tmp/a.parquet" > "$tmp/import.out" 2>&1 \
    || { cat "$tmp/import.out" >&2; die "import failed"; }
"$BIN/duckdb-mtree" export "$tmp/a.duckdb" > "$tmp/a.out" 2> "$tmp/export.err" \
    || { cat "$tmp/export.err" >&2; die "export failed"; }
if cmp -s "$tmp/a.txt" "$tmp/a.out"; then
    result "A2  import -> export gives the same text" ok
else
    result "A2  import -> export gives the same text" FAIL "first differences below"
    diff "$tmp/a.txt" "$tmp/a.out" | head -20 | sed 's/^/        /'
fi

# ---------------------------------------------------------------------------
printf '\n== B. exclude lines for unreadable files whose names have glob characters\n\n'

mkdir "$b" "$b/ud[1]" || die "cannot make $b"
printf x > "$b/plain"
printf x > "$b/ok[1]"            # readable, with brackets: must not be excluded
printf x > "$b/ud[1]/f"
for n in 'u?x' 'u*r' 'u[1]' 'u\slash' "u's"; do
    printf x > "$b/$n" || die "cannot make '$n'"
    chmod 000 "$b/$n"
done
chmod 000 "$b/ud[1]"

# B1: the premise. Without exclusions mtree must complain.
"$MTREE" -c -K "$KEYS" -p "$b" > "$tmp/b0.txt" 2> "$tmp/b0.err"
if [ -s "$tmp/b0.err" ]; then
    result "B1  without exclusions mtree complains about unreadable files" ok "$(head -1 "$tmp/b0.err")"
else
    result "B1  without exclusions mtree complains about unreadable files" FAIL "it did not, so B3 and B4 mean nothing"
fi

# B2: let the tool find them. It appends to the exclude file.
: > "$tmp/b.exclude"
"$BIN/mtree-exclude-disallowed-files" -p "$b" -X "$tmp/b.exclude" > "$tmp/b.tool" 2>&1
n=$(grep -c . "$tmp/b.exclude")
if [ "$n" -eq 6 ]; then
    result "B2  the tool excluded the 6 unreadable paths" ok
else
    result "B2  the tool excluded the 6 unreadable paths" FAIL "$n lines in the exclude file"
fi
printf 'The exclude file the tool wrote:\n'
sed 's/^/    /' "$tmp/b.exclude"
printf '\n'

# B3, B4, B5: mtree with the exclude file.
"$MTREE" -c -K "$KEYS" -X "$tmp/b.exclude" -p "$b" > "$tmp/b1.txt" 2> "$tmp/b1.err"
status=$?
if [ "$status" -eq 0 ] && [ ! -s "$tmp/b1.err" ]; then
    result "B3  with the exclude file mtree runs without errors" ok
else
    result "B3  with the exclude file mtree runs without errors" FAIL "status $status: $(head -1 "$tmp/b1.err")"
fi
left=$(names "$tmp/b1.txt" | grep -c '^u')
if [ "$left" -eq 0 ]; then
    result "B4  none of the unreadable names is in the report" ok
else
    result "B4  none of the unreadable names is in the report" FAIL "$left still there; the lines do not match"
    names "$tmp/b1.txt" | sed 's/^/        /'
fi
if names "$tmp/b1.txt" | grep -Fxq 'plain' && names "$tmp/b1.txt" | grep -q '^ok'; then
    result "B5  the readable names are still there" ok
else
    result "B5  the readable names are still there" FAIL "excluded too much"
fi

printf '\n'
if [ "$fails" -eq 0 ]; then
    printf 'All passed.\n'
    exit 0
fi
printf '%s failed. Send me the output above.\n' "$fails"
exit 1
