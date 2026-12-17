#!/bin/sh
# Run Emacs GUI render benchmarks and summarize the results.

# Copyright (C) 2026 Free Software Foundation, Inc.

# This file is part of GNU Emacs.

# GNU Emacs is free software: you can redistribute it and/or modify
# it under the terms of the GNU General Public License as published by
# the Free Software Foundation, either version 3 of the License, or
# (at your option) any later version.

# GNU Emacs is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
# GNU General Public License for more details.

# You should have received a copy of the GNU General Public License
# along with GNU Emacs.  If not, see <https://www.gnu.org/licenses/>.

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
RUN_EL="$SCRIPT_DIR/render-bench-run.el"
SUMMARY_PY="$SCRIPT_DIR/render-bench-summary.py"

GPUI_BIN="${GPUI_EMACS:-}"
PGTK_BIN="${PGTK_EMACS:-}"
GHOSTEL_GPUI="${GHOSTEL_DIR_GPUI:-}"
GHOSTEL_PGTK="${GHOSTEL_DIR_PGTK:-}"
FONT="${RENDER_BENCH_FONT:-DejaVu Sans Mono-12}"
GPUI_GEOM="${GPUI_GEOMETRY:-140x55}"
PGTK_GEOM="${PGTK_GEOMETRY:-141x56}"
REPEATS="${RENDER_BENCH_REPEATS:-3}"
OUTDIR="${RENDER_BENCH_OUTDIR:-/tmp/render-bench-results}"
DISPLAY_MODE="${RENDER_BENCH_DISPLAY:-auto}"
WESTON_BIN="${WESTON:-}"
WESTON_RENDERER="${WESTON_RENDERER:-vulkan}"
FC="${FONTCONFIG_FILE:-}"
SCENARIOS=""

usage() {
    cat <<'EOF'
Usage: render-bench.sh [OPTIONS]

Run render benchmarks for GPUI and/or PGTK Emacs binaries and print a
summary.  At least one of --gpui or --pgtk is required.

Options:
  --gpui PATH             Emacs executable with GPUI frontend
  --pgtk PATH             Emacs executable with PGTK frontend
  --ghostel-gpui DIR      Ghostel package dir (ghostel.elc + module.so) for GPUI
  --ghostel-pgtk DIR      Ghostel package dir for PGTK
  --font NAME             Emacs font name (default: "DejaVu Sans Mono-12")
  --gpui-geometry SPEC    Frame geometry for GPUI (default: 140x55)
  --pgtk-geometry SPEC    Frame geometry for PGTK (default: 141x56)
  --repeats N             Fresh-process repeats per scenario (default: 3)
  --scenarios LIST        Comma/space-separated scenarios, or "all"/"default"
  --out DIR               Output directory (default: /tmp/render-bench-results)
  --display MODE          auto | weston | current (default: auto)
  --weston PATH           Weston binary for isolated headless Wayland
  --fontconfig FILE       FONTCONFIG_FILE passed to both Emacsen
  --help                  Show this help

Default scenarios: scroll-big stream-full stream-scroll layout-split
  layout-resize layout-sidebar load-big, plus ghostel-* scenarios when a
  ghostel directory is supplied.  "all" also adds unicode-* scenarios.

Environment equivalents: GPUI_EMACS, PGTK_EMACS, GHOSTEL_DIR_GPUI,
GHOSTEL_DIR_PGTK, RENDER_BENCH_FONT, GPUI_GEOMETRY, PGTK_GEOMETRY,
RENDER_BENCH_REPEATS, RENDER_BENCH_OUTDIR, RENDER_BENCH_DISPLAY, WESTON,
WESTON_RENDERER, FONTCONFIG_FILE.
EOF
}

die() {
    printf 'render-bench: %s\n' "$*" >&2
    exit 2
}

while [ $# -gt 0 ]; do
    case "$1" in
        --gpui) GPUI_BIN=$2; shift 2 ;;
        --pgtk) PGTK_BIN=$2; shift 2 ;;
        --ghostel-gpui) GHOSTEL_GPUI=$2; shift 2 ;;
        --ghostel-pgtk) GHOSTEL_PGTK=$2; shift 2 ;;
        --font) FONT=$2; shift 2 ;;
        --gpui-geometry) GPUI_GEOM=$2; shift 2 ;;
        --pgtk-geometry) PGTK_GEOM=$2; shift 2 ;;
        --repeats) REPEATS=$2; shift 2 ;;
        --scenarios) SCENARIOS=$2; shift 2 ;;
        --out) OUTDIR=$2; shift 2 ;;
        --display) DISPLAY_MODE=$2; shift 2 ;;
        --weston) WESTON_BIN=$2; shift 2 ;;
        --fontconfig) FC=$2; shift 2 ;;
        --help|-h) usage; exit 0 ;;
        --) shift; break ;;
        *) die "unknown option: $1 (try --help)" ;;
    esac
done

[ $# -eq 0 ] || die "unexpected argument: $1"
[ -n "$GPUI_BIN" ] || [ -n "$PGTK_BIN" ] || die "provide --gpui and/or --pgtk"

resolve_bin() {
    if command -v "$1" >/dev/null 2>&1; then
        command -v "$1"
    else
        printf '%s\n' "$1"
    fi
}

BUILDS=""
if [ -n "$GPUI_BIN" ]; then
    GPUI_BIN=$(resolve_bin "$GPUI_BIN")
    [ -x "$GPUI_BIN" ] || die "GPUI executable not found: $GPUI_BIN"
    BUILDS="$BUILDS gpui"
fi
if [ -n "$PGTK_BIN" ]; then
    PGTK_BIN=$(resolve_bin "$PGTK_BIN")
    [ -x "$PGTK_BIN" ] || die "PGTK executable not found: $PGTK_BIN"
    BUILDS="$BUILDS pgtk"
fi
if [ -n "$GHOSTEL_GPUI" ] && [ ! -d "$GHOSTEL_GPUI" ]; then
    die "ghostel-gpui directory not found: $GHOSTEL_GPUI"
fi
if [ -n "$GHOSTEL_PGTK" ] && [ ! -d "$GHOSTEL_PGTK" ]; then
    die "ghostel-pgtk directory not found: $GHOSTEL_PGTK"
fi

BASE_SCENARIOS="scroll-big stream-full stream-scroll layout-split layout-resize layout-sidebar load-big"
GHOSTEL_SCENARIOS="ghostel-scroll ghostel-stream ghostel-layout-split ghostel-layout-resize ghostel-load"
UNICODE_SCENARIOS="unicode-mixed unicode-cjk unicode-emoji unicode-nerd"

case "${SCENARIOS:-default}" in
    default)
        SCENARIO_LIST="$BASE_SCENARIOS"
        if [ -n "$GHOSTEL_GPUI" ] || [ -n "$GHOSTEL_PGTK" ]; then
            SCENARIO_LIST="$SCENARIO_LIST $GHOSTEL_SCENARIOS"
        fi
        ;;
    all)
        SCENARIO_LIST="$BASE_SCENARIOS $UNICODE_SCENARIOS"
        if [ -n "$GHOSTEL_GPUI" ] || [ -n "$GHOSTEL_PGTK" ]; then
            SCENARIO_LIST="$SCENARIO_LIST $GHOSTEL_SCENARIOS"
        fi
        ;;
    *)
        SCENARIO_LIST=$(printf '%s\n' "$SCENARIOS" | tr ',' ' ')
        ;;
esac

mkdir -p "$OUTDIR"
rm -f "$OUTDIR"/gpui-*.json "$OUTDIR"/pgtk-*.json
rm -f "$OUTDIR"/gpui-*.log "$OUTDIR"/pgtk-*.log
rm -f "$OUTDIR"/gpui-*.out "$OUTDIR"/pgtk-*.out

MODE=current
case "$DISPLAY_MODE" in
    auto)
        if [ -n "$WESTON_BIN" ] || command -v weston >/dev/null 2>&1; then
            MODE=weston
        fi
        ;;
    weston) MODE=weston ;;
    current) MODE=current ;;
    *) die "unknown --display mode: $DISPLAY_MODE" ;;
esac

XDG_TMP=""
WESTON_PID=""
WAYLAND_SOCK=""

cleanup() {
    status=$?
    if [ -n "$WESTON_PID" ]; then
        kill "$WESTON_PID" 2>/dev/null || true
        wait "$WESTON_PID" 2>/dev/null || true
    fi
    if [ -n "$XDG_TMP" ]; then
        rm -rf "$XDG_TMP"
    fi
    exit "$status"
}
trap cleanup EXIT HUP INT TERM

if [ "$MODE" = weston ]; then
    if [ -z "$WESTON_BIN" ]; then
        WESTON_BIN=$(resolve_bin weston)
    else
        WESTON_BIN=$(resolve_bin "$WESTON_BIN")
    fi
    [ -x "$WESTON_BIN" ] || die "weston binary not found: $WESTON_BIN"
    XDG_TMP=$(mktemp -d "${TMPDIR:-/tmp}/render-bench-xdg.XXXXXX")
    chmod 700 "$XDG_TMP"
    WAYLAND_SOCK=render-bench-wayland
    XDG_RUNTIME_DIR="$XDG_TMP" "$WESTON_BIN" \
        --backend=headless --renderer="$WESTON_RENDERER" \
        --width=1600 --height=1200 --scale=1 \
        --socket="$WAYLAND_SOCK" --no-config --idle-time=0 --fake-seat \
        --log="$OUTDIR/weston.log" >"$OUTDIR/weston.out" 2>&1 &
    WESTON_PID=$!
    n=0
    while [ "$n" -lt 50 ]; do
        [ -S "$XDG_TMP/$WAYLAND_SOCK" ] && break
        if ! kill -0 "$WESTON_PID" 2>/dev/null; then
            printf 'render-bench: weston failed to start; see %s\n' \
                   "$OUTDIR/weston.log" >&2
            exit 1
        fi
        sleep 0.1
        n=$((n + 1))
    done
    if [ ! -S "$XDG_TMP/$WAYLAND_SOCK" ]; then
        die "weston socket did not appear"
    fi
    sleep 0.5
fi

TIMEOUT_BIN=""
if command -v timeout >/dev/null 2>&1; then
    TIMEOUT_BIN=$(command -v timeout)
fi

scenario_lines() {
    case "$1" in
        scroll-big) printf '%s\n' 50000 ;;
        load-big) printf '%s\n' 100000 ;;
        ghostel-scroll) printf '%s\n' 3000 ;;
        ghostel-stream|ghostel-layout-split|ghostel-layout-resize) printf '%s\n' 2000 ;;
        ghostel-load) printf '%s\n' 5000 ;;
        *) printf '\n' ;;
    esac
}

scenario_iters() {
    case "$1" in
        stream-full) printf '%s\n' 30 ;;
        stream-scroll) printf '%s\n' 40 ;;
        layout-split|layout-resize|layout-sidebar) printf '%s\n' 30 ;;
        ghostel-scroll) printf '%s\n' 30 ;;
        ghostel-stream|ghostel-layout-split|ghostel-layout-resize) printf '%s\n' 20 ;;
        unicode-*) printf '%s\n' 12 ;;
        *) printf '\n' ;;
    esac
}

FAILURES=0

run_one() {
    build=$1
    scenario=$2
    rep=$3
    bin=$4
    geom=$5
    gdir=$6
    out="$OUTDIR/${build}-${scenario}-r${rep}.json"
    log="$OUTDIR/${build}-${scenario}-r${rep}.log"
    lines=$(scenario_lines "$scenario")
    iters=$(scenario_iters "$scenario")

    set -- env
    if [ "$MODE" = weston ]; then
        set -- "$@" -u DISPLAY -u GDK_BACKEND \
            WAYLAND_DISPLAY="$WAYLAND_SOCK" XDG_RUNTIME_DIR="$XDG_TMP"
    fi
    if [ -n "$FC" ]; then
        set -- "$@" FONTCONFIG_FILE="$FC"
    fi
    set -- "$@" \
        RENDER_BENCH_SCENARIO="$scenario" \
        RENDER_BENCH_OUT="$out" \
        RENDER_BENCH_LOG="$log"
    if [ -n "$lines" ]; then
        set -- "$@" RENDER_BENCH_LINES="$lines"
    fi
    if [ -n "$iters" ]; then
        set -- "$@" RENDER_BENCH_ITERS="$iters"
    fi
    if [ -n "$gdir" ]; then
        set -- "$@" RENDER_BENCH_GHOSTEL_DIR="$gdir"
    fi
    if [ -n "$TIMEOUT_BIN" ]; then
        set -- "$@" "$TIMEOUT_BIN" 180
    fi
    set -- "$@" "$bin" -Q -g "$geom" -fn "$FONT" -l "$RUN_EL"

    printf 'run %-5s %-22s r%d ... ' "$build" "$scenario" "$rep"
    if "$@" >"$OUTDIR/${build}-${scenario}-r${rep}.out" 2>&1; then
        printf 'ok\n'
    else
        ec=$?
        printf 'FAILED (exit %s)\n' "$ec"
        FAILURES=$((FAILURES + 1))
    fi
}

rep=1
while [ "$rep" -le "$REPEATS" ]; do
    for scenario in $SCENARIO_LIST; do
        for build in $BUILDS; do
            case "$build" in
                gpui)
                    bin=$GPUI_BIN
                    geom=$GPUI_GEOM
                    gdir=$GHOSTEL_GPUI
                    ;;
                pgtk)
                    bin=$PGTK_BIN
                    geom=$PGTK_GEOM
                    gdir=$GHOSTEL_PGTK
                    ;;
                *) continue ;;
            esac
            case "$scenario" in
                ghostel-*)
                    if [ -z "$gdir" ]; then
                        printf 'skip %-5s %-22s (no ghostel dir)\n' \
                               "$build" "$scenario"
                        continue
                    fi
                    ;;
            esac
            run_one "$build" "$scenario" "$rep" "$bin" "$geom" "$gdir"
        done
    done
    rep=$((rep + 1))
done

printf '\n'
if command -v python3 >/dev/null 2>&1 && [ -f "$SUMMARY_PY" ]; then
    python3 "$SUMMARY_PY" "$OUTDIR" | tee "$OUTDIR/summary.txt"
else
    printf 'Results written to %s\n' "$OUTDIR"
fi

if [ "$FAILURES" -ne 0 ]; then
    printf '\n%d benchmark run(s) failed.\n' "$FAILURES" >&2
    exit 1
fi
