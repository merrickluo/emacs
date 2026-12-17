#!/usr/bin/env python3
"""Summarize render-bench JSON results into a compact text table."""

import glob
import json
import os
import re
import statistics
import sys
from collections import defaultdict


SCENARIO_ORDER = [
    "scroll-big",
    "stream-full",
    "stream-scroll",
    "layout-split",
    "layout-resize",
    "layout-sidebar",
    "load-big",
    "ghostel-scroll",
    "ghostel-stream",
    "ghostel-layout-split",
    "ghostel-layout-resize",
    "ghostel-load",
    "unicode-mixed",
    "unicode-cjk",
    "unicode-emoji",
    "unicode-nerd",
]


def median(values):
    return statistics.median(values) if values else None


def fmt_ms(us):
    return "-" if us is None else f"{us / 1000.0:.2f}"


def main():
    outdir = sys.argv[1] if len(sys.argv) > 1 else "."
    files = sorted(glob.glob(os.path.join(outdir, "*.json")))
    if not files:
        print(f"No JSON result files in {outdir}")
        return 1

    data = defaultdict(lambda: defaultdict(list))
    metas = defaultdict(list)
    errors = []
    for path in files:
        base = os.path.basename(path)
        match = re.match(r"^(gpui|pgtk)-(.+)-r\d+\.json$", base)
        if not match:
            continue
        build, scenario = match.group(1), match.group(2)
        try:
            with open(path, encoding="utf-8") as fh:
                doc = json.load(fh)
        except Exception as exc:  # noqa: BLE001
            errors.append(f"{base}: invalid JSON: {exc}")
            continue
        if "error" in doc:
            errors.append(f"{base}: {doc['error']}")
            continue
        data[scenario][build].append(doc)
        meta = doc.get("meta") or {}
        metas[build].append(meta)

    if not data:
        print(f"No usable results in {outdir}")
        for err in errors:
            print(f"ERROR: {err}")
        return 1

    print(f"Results: {outdir}")
    print("Builds:")
    for build in ("gpui", "pgtk"):
        if build not in metas:
            continue
        sample = metas[build][0]
        attrs = {
            "body_chars": set(),
            "body_pixel": set(),
            "frame_pixel": set(),
            "scale": set(),
        }
        for meta in metas[build]:
            for key in attrs:
                if key in meta:
                    attrs[key].add(str(meta[key]))
        print(
            f"  {build}: emacs {sample.get('emacs_version', '?')} "
            f"ws={sample.get('window_system', '?')} "
            f"body_chars={','.join(sorted(attrs['body_chars'])) or '?'} "
            f"body_pixel={','.join(sorted(attrs['body_pixel'])) or '?'} "
            f"frame={','.join(sorted(attrs['frame_pixel'])) or '?'} "
            f"scale={','.join(sorted(attrs['scale'])) or '?'}"
        )

    if "gpui" in metas and "pgtk" in metas:
        gpui_chars = {m.get("body_chars") for m in metas["gpui"]}
        pgtk_chars = {m.get("body_chars") for m in metas["pgtk"]}
        if gpui_chars and pgtk_chars and not (gpui_chars & pgtk_chars):
            print(
                "WARNING: GPUI and PGTK body character grid differs; "
                "adjust --gpui-geometry/--pgtk-geometry for comparable numbers."
            )

    print()
    header = (
        f"{'Scenario':22s} {'Case':13s} {'GPUI ms':>8s} {'PGTK ms':>8s} "
        f"{'Ratio':>6s} {'G paint':>8s} {'G lat':>8s} {'CPU G/P ms':>12s}"
    )
    print(header)
    print("-" * len(header))

    try:
        clk = os.sysconf("SC_CLK_TCK")
    except (ValueError, OSError):
        clk = 100

    seen_scenarios = list(SCENARIO_ORDER) + sorted(
        s for s in data if s not in SCENARIO_ORDER
    )

    for scenario in seen_scenarios:
        if scenario not in data:
            continue
        builds = data[scenario]
        groups = {}
        for build, docs in builds.items():
            by_label = defaultdict(list)
            for doc in docs:
                for sample in doc.get("results", {}).get("samples", []):
                    by_label[sample.get("label") or "main"].append(sample)
            groups[build] = by_label

        labels = []
        for build in ("gpui", "pgtk"):
            for label in groups.get(build, {}):
                if label not in labels:
                    labels.append(label)

        for label in labels:
            gpui = groups.get("gpui", {}).get(label, [])
            pgtk = groups.get("pgtk", {}).get(label, [])
            if not gpui and not pgtk:
                continue
            g_rd = median([s["redisplay_us"] for s in gpui if "redisplay_us" in s])
            p_rd = median([s["redisplay_us"] for s in pgtk if "redisplay_us" in s])
            ratio = None
            if g_rd is not None and p_rd not in (None, 0):
                ratio = f"{g_rd / p_rd:.2f}x"
            g_paint = median(
                [s["paint_us"] for s in gpui if s.get("paint_us") is not None]
            )
            g_lat = median(
                [
                    s["paint_latency_us"]
                    for s in gpui
                    if s.get("paint_latency_us") is not None
                ]
            )

            def cpu_per_frame(docs):
                vals = []
                for doc in docs:
                    res = doc.get("results", {})
                    iters = res.get("iterations")
                    ticks = res.get("cpu_ticks_delta")
                    if scenario in ("load-big", "ghostel-load"):
                        continue
                    if iters and ticks is not None:
                        vals.append(ticks * 1000.0 / clk / iters)
                return median(vals)

            g_cpu = cpu_per_frame(builds.get("gpui", []))
            p_cpu = cpu_per_frame(builds.get("pgtk", []))
            cpu_text = "-"
            if g_cpu is not None or p_cpu is not None:
                cpu_text = (
                    f"{g_cpu:.1f}/{p_cpu:.1f}"
                    if g_cpu is not None and p_cpu is not None
                    else (f"{g_cpu:.1f}/-" if g_cpu is not None else f"-/{p_cpu:.1f}")
                )
            print(
                f"{scenario:22s} {label:13s} "
                f"{fmt_ms(g_rd):>8s} {fmt_ms(p_rd):>8s} "
                f"{(ratio or '-'):>6s} "
                f"{fmt_ms(g_paint):>8s} {fmt_ms(g_lat):>8s} {cpu_text:>12s}"
            )

        # Extra setup/breakdown numbers for this scenario.
        setup_parts = []
        for build in ("gpui", "pgtk"):
            docs = builds.get(build, [])
            creation = [
                d["results"].get("creation_us")
                for d in docs
                if d.get("results", {}).get("creation_us")
            ]
            populate = [
                d["results"].get("populate_us")
                for d in docs
                if d.get("results", {}).get("populate_us")
            ]
            if creation:
                setup_parts.append(f"{build} creation {median(creation)/1000:.1f} ms")
            if populate:
                setup_parts.append(f"{build} populate {median(populate)/1000:.1f} ms")
            if scenario == "ghostel-stream":
                write = [
                    s["write_us"]
                    for d in docs
                    for s in d.get("results", {}).get("samples", [])
                    if "write_us" in s
                ]
                redraw = [
                    s["redraw_us"]
                    for d in docs
                    for s in d.get("results", {}).get("samples", [])
                    if "redraw_us" in s
                ]
                if write and redraw:
                    setup_parts.append(
                        f"{build} ghostel write/redraw "
                        f"{median(write)/1000:.2f}/{median(redraw)/1000:.2f} ms"
                    )
        if setup_parts:
            print(f"  setup: {'; '.join(setup_parts)}")

    if errors:
        print()
        print(f"Errors ({len(errors)}):")
        for err in errors:
            print(f"  ERROR: {err}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
