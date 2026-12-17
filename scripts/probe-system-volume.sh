#!/bin/sh
# probe-system-volume.sh: is a report of the read-only system volume
# ('Macintosh HD', `mtree -p /`) affected by firmlinks like the report of the data
# volume was? (W5 in REMAINING_WORK.md)
#
# On the data volume, `..` out of a firmlink led to `/` instead of back to the
# data volume's root, and mtree went wrong (K1-K3). From `/` the firmlinks are
# reached by their usual names, so `..` should lead back to `/`. This script
# tests that, instead of assuming it:
#
#   1. where `..` leads from the firmlinks, and their device numbers;
#   2. whether the `..` test of mtree-segments finds any firmlink under `/`;
#   3. a report of `/` (made now, or an existing one: REPORT=...), with
#      everything it writes to stderr;
#   4. the report in a database, with the checks of system-volume-checks.sql:
#      paths twice, directories sharing an inode, entries with the root's inode;
#   5. the top-level names of the report against `ls -A /`.
#
# Run it from the repository root, as an ordinary user: it asks for sudo where
# mtree needs it. Making the report takes as long as it does for the README
# (a good part of an hour is possible); REPORT=path skips that.
#
#     cargo build --release
#     scripts/probe-system-volume.sh
#     REPORT=mtree_out/macintosh_hd.txt scripts/probe-system-volume.sh
#
# Settings, all optional:
#     BIN=target/release  OUT=probe-system-volume  MTREE=mtree
#     EXCL=mtree_excl_macOS_Catalina_Macintosh_HD.txt   the exclude file
#     REPORT=             an existing report of / (its header must say `tree: /`)
#     SCAN=1              0 skips step 2 (it reads one byte of every file under /)
#     KEYS=...            the -K list (default: the one of the README)
#     SUDO=sudo           the empty string runs mtree without sudo
#
# Exit status: 0 if everything passed, 1 if something failed, 2 if it could not run.

set -u

BIN=${BIN:-target/release}
OUT=${OUT:-probe-system-volume}
MTREE=${MTREE:-mtree}
EXCL=${EXCL:-mtree_excl_macOS_Catalina_Macintosh_HD.txt}
REPORT=${REPORT:-}
SCAN=${SCAN:-1}
KEYS=${KEYS:-cksum,gname,md5digest,sha1digest,ripemd160digest,btime,atime,ctime,ptime,inode,xattrsdigest,acldigest,type}
SUDO=${SUDO-sudo}
here=$(cd "$(dirname "$0")" && pwd)

die() { printf 'probe-system-volume: %s\n' "$*" >&2; exit 2; }

for p in duckdb-mtree mtree-segments; do
    [ -x "$BIN/$p" ] || die "$BIN/$p not found; run 'cargo build --release' in the repository root"
done
command -v duckdb >/dev/null 2>&1 || die "the duckdb command is needed for the checks (brew install duckdb)"
[ -f "$EXCL" ] || die "exclude file '$EXCL' not found: run from the repository root, or set EXCL="
[ -z "$REPORT" ] || [ -f "$REPORT" ] || die "REPORT '$REPORT' not found"
[ -z "$REPORT" ] && { command -v "$MTREE" >/dev/null 2>&1 || die "no '$MTREE' in the PATH"; }
[ -f "$here/system-volume-checks.sql" ] || die "$here/system-volume-checks.sql is missing"

mkdir -p "$OUT" || die "cannot make $OUT"
[ -z "$SUDO" ] || "$SUDO" -v || die "sudo is needed"

fails=0
result() { # result <label> <ok|FAIL|note> <detail>
    printf '  %-62s %s\n' "$1" "$2${3:+  ($3)}"
    [ "$2" = FAIL ] && fails=$((fails + 1))
    return 0
}
db() { duckdb -readonly "$OUT/system.duckdb" "$@"; }

# ---------------------------------------------------------------------------
printf '\n== 1. Where does ".." lead, and on which device are the firmlinks?\n\n'
for d in /Applications /System/Volumes/Data/Applications /Library /System/Volumes/Data/Library /usr/local; do
    # cd -P: the `..` of the kernel, not the textual one of the shell
    to=$( (cd "$d" 2>/dev/null && cd -P .. && pwd -P) || printf 'cannot enter')
    printf '   %-45s leads to  %s\n' "$d/.." "$to"
done
printf '\n   device numbers:\n'
for d in / /Applications /Library /Users /usr/local /private /System/Volumes/Data; do
    n=$(stat -f %d "$d" 2>/dev/null)
    case $n in ''|*[!0-9]*) n='?' ;; esac
    printf '   %-45s %s\n' "$d" "$n"
done

# ---------------------------------------------------------------------------
printf '\n== 2. Does the ".." test of mtree-segments find firmlinks under /?\n\n'
firmlinks='-'
if [ "$SCAN" = 1 ]; then
    rm -rf "$OUT/work"
    # The command after -- is not run with --plan-only; it has to be there.
    $SUDO "$BIN/mtree-segments" -p / -X "$EXCL" -w "$OUT/work" --plan-only \
        -- "$MTREE" -c -x -K inode,type > "$OUT/plan.txt" 2>&1
    status=$?
    [ -z "$SUDO" ] || $SUDO chown -R "$(id -u):$(id -g)" "$OUT/work" 2>/dev/null
    grep -E 'done:|segments?:' "$OUT/plan.txt" | sed 's/^/   /'
    firmlinks=$(grep -o '[0-9]* firmlinks' "$OUT/plan.txt" | head -1 | cut -d' ' -f1)
    if [ "$status" -ne 0 ] || [ -z "$firmlinks" ]; then
        result "S1  the scan ran" FAIL "status $status; see $OUT/plan.txt"
        firmlinks='-'
    fi
else
    printf '   skipped (SCAN=0)\n'
fi

# ---------------------------------------------------------------------------
printf '\n== 3. The report of /\n\n'
if [ -n "$REPORT" ]; then
    report=$REPORT
    printf '   using %s\n' "$report"
    : > "$OUT/system.err"
    mtree_status=0
else
    report=$OUT/system.txt
    printf '   making %s (this takes a while)...\n' "$report"
    t0=$(date +%s)
    $SUDO "$MTREE" -c -x -X "$EXCL" -K "$KEYS" -p / > "$report" 2> "$OUT/system.err"
    mtree_status=$?
    printf '   done in %s s, exit status %s\n' "$(( $(date +%s) - t0 ))" "$mtree_status"
fi
if [ -s "$OUT/system.err" ]; then
    printf '   mtree wrote to stderr (first lines):\n'
    head -5 "$OUT/system.err" | sed 's/^/      /'
fi
tree=$(grep -m1 'tree:' "$report" | sed 's/^#[[:space:]]*tree: //')
printf '   the report says: tree: %s\n' "$tree"

# ---------------------------------------------------------------------------
printf '\n== 4. The report in a database, and the checks on it\n\n'
rm -f "$OUT/system.duckdb" "$OUT/system.duckdb.wal" "$OUT/system.parquet"
"$BIN/duckdb-mtree" import "$report" "$OUT/system.duckdb" "$OUT/system.parquet" \
    || die "import failed (a keyword the importer does not know? the message above says)"
db < "$here/system-volume-checks.sql"

# ---------------------------------------------------------------------------
printf '\n== 5. Top-level names: the report against ls -A /\n\n'
db -csv -noheader -c "SELECT DISTINCT split_part(path, '/', 2) FROM mtree_entries WHERE path LIKE './%'" \
    | sort > "$OUT/names-report.txt"
ls -A / | sort > "$OUT/names-ls.txt"
only_report=$(comm -23 "$OUT/names-report.txt" "$OUT/names-ls.txt")
only_ls=$(comm -13 "$OUT/names-report.txt" "$OUT/names-ls.txt")
printf '   in the report, not in ls -A /:\n'; printf '%s\n' "$only_report" | sed 's/^/      /'
printf '   in ls -A /, not in the report (the exclude file and -x leave some out):\n'
printf '%s\n' "$only_ls" | sed 's/^/      /'

# ---------------------------------------------------------------------------
printf '\n== 6. What duckdb-mtree check says\n\n'
"$BIN/duckdb-mtree" check "$report" 2>&1 | head -3 | sed 's/^/   /'
printf '   (exit status 4 means: not a report of the data volume, so not checked)\n'

# ---------------------------------------------------------------------------
printf '\n== Result\n\n'
q() { db -csv -noheader -c "$1"; }
dups=$(q "SELECT count(*) FROM (SELECT path FROM mtree_entries WHERE path IS NOT NULL GROUP BY path HAVING count(*) > 1)")
shared=$(q "SELECT count(*) FROM (SELECT inode FROM mtree_entries WHERE entry_type = 'dir' AND inode IS NOT NULL GROUP BY inode HAVING count(*) > 1)")
rootdup=$(q "SELECT count(*) FROM mtree_entries WHERE inode = (SELECT inode FROM mtree_entries WHERE path = '.') AND path <> '.'")

[ "$firmlinks" = '-' ] || { [ "$firmlinks" -eq 0 ] \
    && result "S1  no firmlink found under / by the .. test" ok \
    || result "S1  no firmlink found under / by the .. test" FAIL "$firmlinks found: mtree would be thrown off"; }
if [ -n "$REPORT" ]; then
    result "R1  mtree ran without errors" note "an existing report: what mtree wrote to stderr is not known"
elif [ "$mtree_status" -eq 0 ] && [ ! -s "$OUT/system.err" ]; then
    result "R1  mtree ran without errors" ok
else
    result "R1  mtree ran without errors" FAIL "status $mtree_status, $(grep -c . "$OUT/system.err") lines on stderr"
fi
[ "$tree" = / ] \
    && result "R2  the report is of /" ok \
    || result "R2  the report is of /" FAIL "its header says '$tree'"
[ "$dups" -eq 0 ] \
    && result "R3  no path occurs twice" ok \
    || result "R3  no path occurs twice" FAIL "$dups of them"
[ "$shared" -eq 0 ] \
    && result "R4  no two directories share an inode" ok \
    || result "R4  no two directories share an inode" FAIL "$shared inodes"
[ "$rootdup" -eq 0 ] \
    && result "R5  nothing but the root has the root's inode" ok \
    || result "R5  nothing but the root has the root's inode" FAIL "$rootdup entries"
[ -z "$only_report" ] \
    && result "R6  every top-level name is on ls -A /" ok \
    || result "R6  every top-level name is on ls -A /" FAIL "see section 5"

printf '\nFiles are in %s/.\n' "$OUT"
if [ "$fails" -eq 0 ]; then
    printf 'All passed: from / no sign of the firmlink problem.\n'
    exit 0
fi
printf '%s failed. Send me the output above and %s/plan.txt.\n' "$fails" "$OUT"
exit 1
