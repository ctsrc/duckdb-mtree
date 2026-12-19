#!/bin/sh
# probe-system-volume.sh: is a report of the read-only system volume
# ('Macintosh HD', `mtree -p /`) affected by firmlinks like the report of the data
# volume was? (W5 in REMAINING_WORK.md)
#
# What this found the first time (macOS 10.15.8, where `/` and
# `/System/Volumes/Data` have the same device number): from `/` the firmlinks are consistent (`..` leads back
# to `/`), but `-x` does not stop mtree from walking into /System/Volumes/Data,
# and in there the firmlinks throw it off as before (K1). So a report of `/` made
# as the README says contained the data volume twice, with the system volume's
# `System` inside the data volume's, and mtree stopped at SystemKey. This script
# makes the report the way that avoids this, and tests the result:
#
#   0. the macOS version;
#   1. where `..` leads from the firmlinks, and their device numbers;
#   2. the exclude file: yours, plus ./System/Volumes/Data and the firmlinks of
#      /usr/share/firmlinks (EXCLUDE_DATA=0 leaves them out, to see the damage),
#      then a scan of `/` by mtree-segments, which finds the paths mtree cannot
#      read and adds them, and also finds any firmlink the `..` test can see;
#   3. a report of `/` (made now, or an existing one: REPORT=...), with
#      everything it writes to stderr;
#   4. the report in a database, with the checks of system-volume-checks.sql:
#      the data volume in the report, paths twice, directories sharing an inode;
#   5. the top-level names of the report against `ls -A /`;
#   6. what `duckdb-mtree check` says about the report.
#
# Run it from the repository root, as an ordinary user: it asks for the sudo
# password once, at the start, and keeps sudo unlocked until it ends. Making the
# report takes as long as it does for the README (a good part of an hour is
# possible); REPORT=path skips that.
#
#     cargo build --release
#     scripts/probe-system-volume.sh
#     REPORT=mtree_out/macintosh_hd.txt scripts/probe-system-volume.sh
#
# Settings, all optional:
#     BIN=target/release  OUT=probe-system-volume  MTREE=mtree
#     EXCL=mtree_excl_macOS_Catalina_Macintosh_HD.txt   the exclude file
#     REPORT=             an existing report of / (its header must say `tree: /`)
#     SCAN=1              0 skips the scan in step 2 (it reads one byte of every file)
#     EXCLUDE_DATA=1      0 does not add the data volume and the firmlinks to the exclude file
#     FIRMLINKS=/usr/share/firmlinks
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
EXCLUDE_DATA=${EXCLUDE_DATA:-1}
FIRMLINKS=${FIRMLINKS:-/usr/share/firmlinks}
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
if [ -n "$SUDO" ]; then
    # Ask for the password once, here. sudo forgets it after a few minutes
    # (5 by default), and this script runs for much longer than that, so keep the
    # timestamp fresh from a background job until the script ends. `-n` makes the
    # job fail rather than prompt, so it can never ask for the password itself.
    "$SUDO" -v || die "sudo is needed"
    (
        while "$SUDO" -n -v 2>/dev/null; do
            sleep 50
            kill -0 "$$" 2>/dev/null || exit 0   # the script has gone: stop
        done
    ) &
    sudo_keepalive=$!
    trap 'kill "$sudo_keepalive" 2>/dev/null' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap 'exit 129' HUP
fi

fails=0
result() { # result <label> <ok|FAIL|note> <detail>
    printf '  %-62s %s\n' "$1" "$2${3:+  ($3)}"
    [ "$2" = FAIL ] && fails=$((fails + 1))
    return 0
}
db() { duckdb -readonly "$OUT/system.duckdb" "$@"; }

# ---------------------------------------------------------------------------
printf '\n== 0. The machine\n\n'
if command -v sw_vers >/dev/null 2>&1; then
    sw_vers | sed 's/^/   /'
else
    printf '   (no sw_vers)\n'
fi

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
printf '\n== 2. The exclude file, and a scan of /\n\n'
cp "$EXCL" "$OUT/exclude.txt"
[ -z "$(tail -c 1 "$OUT/exclude.txt")" ] || echo >> "$OUT/exclude.txt"
if [ "$EXCLUDE_DATA" = 1 ]; then
    echo ./System/Volumes/Data >> "$OUT/exclude.txt"
    if [ -f "$FIRMLINKS" ]; then
        # Every line is `<path on />  <TAB>  <path on the data volume>`.
        awk -F'\t' '$1 ~ /^\// { print "." $1 }' "$FIRMLINKS" >> "$OUT/exclude.txt"
    else
        printf '   note: %s not found, so the firmlinks are not excluded\n' "$FIRMLINKS"
    fi
    printf '   %s: your %s lines plus %s\n' "$OUT/exclude.txt" "$(grep -c . "$EXCL")" \
        "$(( $(grep -c . "$OUT/exclude.txt") - $(grep -c . "$EXCL") )) for the data volume and the firmlinks"
else
    printf '   EXCLUDE_DATA=0: your exclude file as it is\n'
fi
run_exclude=$OUT/exclude.txt

firmlinks='-'
if [ "$SCAN" = 1 ]; then
    rm -rf "$OUT/work"
    # The command after -- is not run with --plan-only; it has to be there.
    $SUDO "$BIN/mtree-segments" -p / -X "$OUT/exclude.txt" -w "$OUT/work" --plan-only \
        -- "$MTREE" -c -x -K inode,type > "$OUT/plan.txt" 2>&1
    status=$?
    [ -z "$SUDO" ] || $SUDO chown -R "$(id -u):$(id -g)" "$OUT/work" 2>/dev/null
    grep -E 'done:|segments?:' "$OUT/plan.txt" | sed 's/^/   /'
    firmlinks=$(grep -o '[0-9]* firmlinks' "$OUT/plan.txt" | head -1 | cut -d' ' -f1)
    if [ "$status" -ne 0 ] || [ -z "$firmlinks" ]; then
        result "S1  the scan ran" FAIL "status $status; see $OUT/plan.txt"
        firmlinks='-'
    elif [ -f "$OUT/work/segments/main/exclude.txt" ]; then
        # Your patterns, and the paths the scan found mtree cannot read.
        run_exclude=$OUT/work/segments/main/exclude.txt
        printf '   the exclude file for mtree: %s (%s lines)\n' "$run_exclude" "$(grep -c . "$run_exclude")"
    fi
else
    printf '   scan skipped (SCAN=0)\n'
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
    $SUDO "$MTREE" -c -x -X "$run_exclude" -K "$KEYS" -p / > "$report" 2> "$OUT/system.err"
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
"$BIN/duckdb-mtree" check "$report" > "$OUT/check.txt" 2>&1
check_status=$?
sed 's/^/   /' "$OUT/check.txt"
printf '   (exit status %s; 0 nothing found, 3 the report is wrong, 4 not checked)\n' "$check_status"

# ---------------------------------------------------------------------------
printf '\n== Result\n\n'
q() { db -csv -noheader -c "$1"; }
dups=$(q "SELECT count(*) FROM (SELECT path FROM mtree_entries WHERE path IS NOT NULL GROUP BY path HAVING count(*) > 1)")
shared=$(q "SELECT count(*) FROM (SELECT inode FROM mtree_entries WHERE entry_type = 'dir' AND inode IS NOT NULL AND inode <> 2 GROUP BY inode HAVING count(*) > 1)")
data_entries=$(q "SELECT count(*) FROM mtree_entries WHERE path LIKE './System/Volumes/Data/%'")

[ "$firmlinks" = '-' ] || { [ "$firmlinks" -eq 0 ] \
    && result "S1  no firmlink found under / by the .. test" ok \
    || result "S1  no firmlink found under / by the .. test" FAIL "$firmlinks found: mtree would be thrown off (is the data volume excluded?)"; }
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
[ "$data_entries" -eq 0 ] \
    && result "R3  the data volume is not in the report" ok \
    || result "R3  the data volume is not in the report" FAIL "$data_entries entries below ./System/Volumes/Data"
[ "$dups" -eq 0 ] \
    && result "R4  no path occurs twice" ok \
    || result "R4  no path occurs twice" FAIL "$dups of them"
[ "$shared" -eq 0 ] \
    && result "R5  no two directories share an inode (other than 2)" ok \
    || result "R5  no two directories share an inode (other than 2)" FAIL "$shared inodes"
[ -z "$only_report" ] \
    && result "R6  every top-level name is on ls -A /" ok \
    || result "R6  every top-level name is on ls -A /" FAIL "see section 5"
case $check_status in
    0) result "R7  duckdb-mtree check finds nothing wrong" ok ;;
    3) result "R7  duckdb-mtree check finds nothing wrong" FAIL "it says the report is wrong; see $OUT/check.txt" ;;
    *) result "R7  duckdb-mtree check finds nothing wrong" note "exit status $check_status" ;;
esac

printf '\nFiles are in %s/.\n' "$OUT"
if [ "$fails" -eq 0 ]; then
    printf 'All passed: from / no sign of the firmlink problem.\n'
    exit 0
fi
printf '%s failed. Send me the output above and %s/plan.txt.\n' "$fails" "$OUT"
exit 1
