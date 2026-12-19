#!/bin/sh
# verify-head.sh: the checks of "Verify HEAD on the Mac" in REMAINING_WORK.md, in
# one run, with time and peak memory.
#
#   1. cargo build --release and cargo test --release, and that the two
#      real-data roundtrips (roundtrip_data_main_segment and
#      roundtrip_data_segment_root) ran and passed;
#   2. `sh <work>/import.sh` (made by mtree-segments), then for every segment
#      database `duckdb-mtree export` and a byte-for-byte compare with the
#      segment's report: the first test of import.sh and of the export command
#      on real data;
#   3. one big report (the report of / made by probe-system-volume.sh, or any
#      other): import, `check`, export and compare, with time and peak memory.
#
# Run it from the repository root, as an ordinary user. It needs no sudo. Steps
# 2 and 3 need reports made earlier; a step whose input is missing is skipped
# and says so. Step 2 imports every segment again (import.sh replaces the
# databases); SKIP_IMPORT=1 exports the databases that are there. The whole run
# is of the order of an hour, most of it the import of the largest reports.
#
#     scripts/verify-head.sh
#     BIG=/tmp/data_nosw.txt scripts/verify-head.sh
#
# Settings, all optional:
#     BIN=target/release  OUT=verify-head
#     WORK=segments_work    the work directory of mtree-segments
#     BIG=probe-system-volume/system.txt   the big report (skipped if missing)
#     SKIP_TESTS=0          1 skips step 1
#     SKIP_IMPORT=0         1 does not run import.sh again in step 2
#     KEEP=0                1 keeps the big database, Parquet file and export
#     FIRMLINKS=/usr/share/firmlinks   the list `check` reads
#     TIME_BIN=/usr/bin/time           what measures time and peak memory
#
# One line per check, `ok` or `FAIL`, then the numbers. Everything the commands
# wrote is in $OUT/*.log; $OUT/*.time has the output of /usr/bin/time.
# If something fails, send the output of this script and the logs it names.
#
# Exit status: 0 if everything that ran passed, 1 if something failed, 2 if it
# could not run.

set -u

BIN=${BIN:-target/release}
OUT=${OUT:-verify-head}
WORK=${WORK:-segments_work}
BIG=${BIG:-probe-system-volume/system.txt}
SKIP_TESTS=${SKIP_TESTS:-0}
SKIP_IMPORT=${SKIP_IMPORT:-0}
KEEP=${KEEP:-0}
FIRMLINKS=${FIRMLINKS:-/usr/share/firmlinks}

die() { printf 'verify-head: %s\n' "$*" >&2; exit 2; }

[ -f Cargo.toml ] || die "run it from the repository root"
command -v cargo >/dev/null 2>&1 || die "cargo not found; install the Rust toolchain (https://rustup.rs)"
mkdir -p "$OUT" || die "cannot make $OUT"

fails=0
result() { # result <label> <ok|FAIL|skipped> <detail>
    printf '  %-66s %s\n' "$1" "$2${3:+  ($3)}"
    [ "$2" = FAIL ] && fails=$((fails + 1))
    return 0
}
tail_of() { # tail_of <file>: the end of a log, indented, after a failure
    [ -f "$1" ] && { printf '      last lines of %s:\n' "$1"; tail -n 8 "$1" | sed 's/^/        /'; }
    return 0
}

# --- how to measure time and peak memory ------------------------------------
# macOS and BSD: /usr/bin/time -l (bytes on macOS, kilobytes elsewhere).
# GNU: /usr/bin/time -v (kilobytes). Found by trying, not by name. The output of
# time goes to stderr, so no `-o` is used: a version that used it found no memory
# figure on macOS 10.15.8.
TIME_BIN=${TIME_BIN:-/usr/bin/time}
TIME_STYLE=none
if [ -x "$TIME_BIN" ]; then
    if "$TIME_BIN" -l true >/dev/null 2>"$OUT/.probe-l.time" \
        && grep -qi 'maximum resident set size' "$OUT/.probe-l.time"; then
        TIME_STYLE=bsd
    elif "$TIME_BIN" -v true >/dev/null 2>"$OUT/.probe-v.time" \
        && grep -q 'Maximum resident set size' "$OUT/.probe-v.time"; then
        TIME_STYLE=gnu
    fi
fi
RSS_DIV=1048576
[ "$(uname -s)" = Darwin ] || RSS_DIV=1024

# measured <name> <command...>: run it with stdout and stderr in $OUT/<name>.log.
# Sets M_RC (exit status), M_SECS (whole seconds) and M_MB (peak memory in MiB,
# or n/a). time prints to stderr, so the command runs inside `sh -c`, which
# redirects the command's own output to the log; what time printed is left for
# $OUT/<name>.time.
measured() {
    m_name=$1; shift
    m_log="$OUT/$m_name.log"; m_tf="$OUT/$m_name.time"
    rm -f "$m_tf"
    m_t0=$(date +%s)
    # shellcheck disable=SC2016  # the quotes are meant: the inner sh expands them
    case $TIME_STYLE in
        bsd) "$TIME_BIN" -l sh -c '"$@" > "$0" 2>&1' "$m_log" "$@" 2> "$m_tf" ;;
        gnu) "$TIME_BIN" -v sh -c '"$@" > "$0" 2>&1' "$m_log" "$@" 2> "$m_tf" ;;
        *) "$@" > "$m_log" 2>&1 ;;
    esac
    M_RC=$?
    M_SECS=$(( $(date +%s) - m_t0 ))
    M_MB=n/a
    case $TIME_STYLE in
        bsd) M_MB=$(awk -v d="$RSS_DIV" 'tolower($0) ~ /maximum resident set size/ { printf "%d", $1 / d + 0.5 }' "$m_tf" 2>/dev/null) ;;
        gnu) M_MB=$(awk -F: -v d=1024 '/Maximum resident set size/ { printf "%d", $2 / d + 0.5 }' "$m_tf" 2>/dev/null) ;;
    esac
    [ -n "$M_MB" ] || M_MB=n/a
}
mb_of() { awk -v n="$(wc -c < "$1")" 'BEGIN { printf "%d", n / 1048576 + 0.5 }'; }
# peak_str [report size in MiB]: the peak of the last `measured` run, as "n/a",
# "118 MiB" or, with a size, "118 MiB = 0.5x the report".
peak_str() {
    case $M_MB in
        n/a) printf 'n/a' ;;
        *)
            if [ "${1:-0}" -gt 0 ]; then
                awk -v m="$M_MB" -v s="$1" 'BEGIN { printf "%d MiB = %.1fx the report", m, m / s }'
            else
                printf '%s MiB' "$M_MB"
            fi
            ;;
    esac
}

# --- 0. the machine ---------------------------------------------------------
printf '\n== 0. The machine\n\n'
if command -v sw_vers >/dev/null 2>&1; then
    sw_vers | sed 's/^/   /'
else
    printf '   %s\n' "$(uname -sr)"
fi
printf '   %s\n' "$(cargo --version)"
head=$(git rev-parse --short HEAD 2>/dev/null || echo '?')
dirty=''; [ -n "$(git status --porcelain 2>/dev/null)" ] && dirty=' (uncommitted changes)'
printf '   HEAD %s%s\n' "$head" "$dirty"
case $TIME_STYLE in
    none)
        printf '   %s does not report memory here: peak memory will be n/a. What it said:\n' "$TIME_BIN"
        for f in "$OUT/.probe-l.time" "$OUT/.probe-v.time"; do
            [ -f "$f" ] && { printf '     %s:\n' "$(basename "$f")"; head -n 3 "$f" | sed 's/^/       /'; }
        done
        ;;
    *) printf '   time and peak memory: %s (%s style)\n' "$TIME_BIN" "$TIME_STYLE" ;;
esac

# --- 1. build and test ------------------------------------------------------
printf '\n== 1. cargo build and cargo test\n\n'
if [ "$SKIP_TESTS" = 1 ]; then
    result "B1 cargo build --release" skipped "SKIP_TESTS=1"
    result "T1 cargo test --release" skipped "SKIP_TESTS=1"
    result "T2 the two real-data roundtrips ran and passed" skipped "SKIP_TESTS=1"
else
    measured build cargo build --release
    if [ "$M_RC" -eq 0 ]; then
        result "B1 cargo build --release" ok "$M_SECS s"
    else
        result "B1 cargo build --release" FAIL "exit status $M_RC"
        tail_of "$OUT/build.log"
    fi
    measured test cargo test --release
    passed=$(awk '/^test result:/ { n += $4 } END { print n + 0 }' "$OUT/test.log")
    failed=$(grep -c '^test .* \.\.\. FAILED' "$OUT/test.log")
    if [ "$M_RC" -eq 0 ] && [ "$failed" -eq 0 ]; then
        result "T1 cargo test --release" ok "$passed tests, $M_SECS s"
    else
        result "T1 cargo test --release" FAIL "exit status $M_RC, $failed failed, $passed passed"
        grep '^test .* \.\.\. FAILED' "$OUT/test.log" | sed 's/^/        /'
        tail_of "$OUT/test.log"
    fi
    missing=''
    for t in roundtrip_data_main_segment roundtrip_data_segment_root; do
        grep -q "roundtrip::$t \.\.\. ok" "$OUT/test.log" || missing="$missing $t"
    done
    if [ -z "$missing" ]; then
        result "T2 the two real-data roundtrips ran and passed" ok
    else
        result "T2 the two real-data roundtrips ran and passed" FAIL "not ok:$missing"
    fi
fi

DM="$BIN/duckdb-mtree"
[ -x "$DM" ] || die "$DM not found; run 'cargo build --release' first (or set BIN=)"

# --- 2. import.sh and export on the segment databases -----------------------
printf '\n== 2. import.sh, then export of every segment database\n\n'
if [ ! -f "$WORK/import.sh" ]; then
    result "I1 import.sh imports every segment report" skipped "no $WORK/import.sh; run mtree-segments, or set WORK="
    result "E1 every segment database exports to its report" skipped "no $WORK/import.sh"
else
    if [ "$SKIP_IMPORT" = 1 ]; then
        result "I1 import.sh imports every segment report" skipped "SKIP_IMPORT=1"
    else
        measured import-all sh "$WORK/import.sh"
        n=0
        for f in "$WORK"/db/*.duckdb; do [ -f "$f" ] && n=$((n + 1)); done
        if [ "$M_RC" -eq 0 ] && [ "$n" -gt 0 ]; then
            result "I1 import.sh imports every segment report" ok "$n databases, $M_SECS s, peak $(peak_str)"
        else
            result "I1 import.sh imports every segment report" FAIL "exit status $M_RC, $n databases"
            tail_of "$OUT/import-all.log"
        fi
    fi

    mkdir -p "$OUT/export"
    total=0; good=0; bad=''
    for db in "$WORK"/db/*.duckdb; do
        [ -f "$db" ] || continue
        name=$(basename "$db" .duckdb)
        report="$WORK/segments/$name/report.mtree"
        total=$((total + 1))
        if [ ! -f "$report" ]; then
            bad="$bad $name"
            printf '   FAIL  %-34s no report %s\n' "$name" "$report"
            continue
        fi
        measured "export-$name" "$DM" export "$db" "$OUT/export/$name.txt"
        if [ "$M_RC" -eq 0 ] && cmp -s "$OUT/export/$name.txt" "$report"; then
            good=$((good + 1))
            printf '   ok    %-34s %6s MiB report, %3s s, peak %s\n' \
                "$name" "$(mb_of "$report")" "$M_SECS" "$(peak_str)"
            rm -f "$OUT/export/$name.txt"
        else
            bad="$bad $name"
            printf '   FAIL  %-34s exit status %s; %s\n' "$name" "$M_RC" \
                "$(cmp "$OUT/export/$name.txt" "$report" 2>&1 | head -n 1)"
        fi
    done
    if [ "$total" -eq 0 ]; then
        result "E1 every segment database exports to its report" FAIL "no databases in $WORK/db"
    elif [ -z "$bad" ]; then
        result "E1 every segment database exports to its report" ok "$good of $total identical"
    else
        result "E1 every segment database exports to its report" FAIL "$good of $total identical; differ:$bad"
        printf '      the exports are in %s/export/\n' "$OUT"
    fi
fi

# --- 3. one big report, at scale --------------------------------------------
printf '\n== 3. A big report: import, check, export\n\n'
if [ ! -f "$BIG" ]; then
    result "L1 import of the big report" skipped "no $BIG; set BIG="
    result "L2 check does not fail" skipped "no $BIG"
    result "L3 export is identical to the report" skipped "no $BIG"
else
    size=$(mb_of "$BIG")
    printf '   report: %s (%s MiB)\n\n' "$BIG" "$size"
    big_db="$OUT/big.duckdb"; big_stage="$OUT/big_staged.parquet"; big_back="$OUT/big_export.txt"
    rm -f "$big_db" "$big_db.wal" "$big_stage" "$big_back"


    measured big-import "$DM" import "$BIG" "$big_db" "$big_stage"
    if [ "$M_RC" -eq 0 ]; then
        result "L1 import of the big report" ok "$M_SECS s, peak $(peak_str "$size"); $(grep '^loaded' "$OUT/big-import.log" | tail -n 1)"
        imported=1
    else
        result "L1 import of the big report" FAIL "exit status $M_RC"
        tail_of "$OUT/big-import.log"
        imported=0
    fi

    measured big-check "$DM" check --firmlinks "$FIRMLINKS" "$BIG"
    verdict=$(grep -E '^(OK|WRONG|POSSIBLY AFFECTED|Not checked)' "$OUT/big-check.log" | head -n 1)
    case $M_RC in
        0|3|4) result "L2 check does not fail" ok "exit status $M_RC, $M_SECS s, peak $(peak_str "$size"); ${verdict:-no verdict line}" ;;
        *) result "L2 check does not fail" FAIL "exit status $M_RC"; tail_of "$OUT/big-check.log" ;;
    esac

    if [ "$imported" -eq 1 ]; then
        measured big-export "$DM" export "$big_db" "$big_back"
        if [ "$M_RC" -eq 0 ] && cmp -s "$big_back" "$BIG"; then
            result "L3 export is identical to the report" ok "$M_SECS s, peak $(peak_str "$size")"
            [ "$KEEP" = 1 ] || rm -f "$big_db" "$big_db.wal" "$big_stage" "$big_back"
        else
            result "L3 export is identical to the report" FAIL "exit status $M_RC; $(cmp "$big_back" "$BIG" 2>&1 | head -n 1)"
            tail_of "$OUT/big-export.log"
            printf '      kept: %s %s\n' "$big_db" "$big_back"
        fi
    else
        result "L3 export is identical to the report" skipped "the import failed"
    fi
fi

# --- result -----------------------------------------------------------------
printf '\n== Result\n\n'
printf 'Logs are in %s/.\n' "$OUT"
if [ "$fails" -eq 0 ]; then
    printf 'All that ran passed.\n'
    exit 0
fi
printf '%s failed.\n' "$fails"
exit 1
