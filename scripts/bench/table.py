#!/usr/bin/env python3
"""Fill the tables in README.md and docs/comparison.md from results.json.

A saboteur number is the average of its three runs. A gap is one missing test: survivors that the same test would
catch are one gap. Only survivors that change behavior count, see `survivors` in results.json.
"""

import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def gaps(survivors):
    return {s["gap"] for s in survivors if s["real"]}


def mean(values):
    values = list(values)
    return sum(values) / len(values)


def number(value):
    return f"{value:.1f}".removesuffix(".0")


def measure(change):
    """The numbers of one change: of saboteur, averaged over its runs, and of cargo-mutants."""
    runs, rules = change["saboteur"], change["cargo-mutants"]
    rule_gaps = gaps(rules["survivors"])
    run_gaps = [gaps(r["survivors"]) for r in runs]
    ours = {
        "mutants": mean(r["mutants"] for r in runs),
        "survivors": mean(len(r["survivors"]) for r in runs),
        "real": mean(sum(s["real"] for s in r["survivors"]) for r in runs),
        "gaps": mean(len(g) for g in run_gaps),
        "only_ours": mean(len(g - rule_gaps) for g in run_gaps),
        "secs": mean(r["secs"] for r in runs),
    }
    theirs = {
        "mutants": rules["mutants"],
        "survivors": len(rules["survivors"]),
        "real": sum(s["real"] for s in rules["survivors"]),
        "gaps": len(rule_gaps),
        "only_ours": 0,
        "secs": rules["secs"],
    }
    for stats in (ours, theirs):
        stats["false_alarms"] = stats["survivors"] - stats["real"]
        stats["duplicate_survivors"] = stats["real"] - stats["gaps"]
        stats["repeats"] = stats["survivors"] - stats["gaps"]
    return ours, theirs


def table(header, rows):
    lines = [header, ["---"] + ["---:"] * (len(header) - 1), *rows]
    return "\n".join("| " + " | ".join(line) + " |" for line in lines)


def cells(ours, theirs, keys):
    return [f"{x[key]:.0f} s" if key == "secs" else number(x[key]) for key in keys for x in (ours, theirs)]


def build(changes):
    measured = [(change, *measure(change)) for change in changes]
    total = [{key: sum(m[i][key] for m in measured) for key in measured[0][1]} for i in (1, 2)]

    def link(change):
        project, commit = change["name"].rsplit("-", 1)
        return f"[{project} {commit}](https://github.com/{change['repo']}/commit/{change['head']})"

    def rows(keys):
        out = []
        for change, ours, theirs in measured:
            out.append([link(change), *cells(ours, theirs, keys)])
        return [*out, ["**All ten**", *(f"**{cell}**" for cell in cells(*total, keys))]]

    def less(ours_val, theirs_val):
        return f"{1 - ours_val / theirs_val:.0%}"

    def speedup(ours_val, theirs_val):
        return f"{theirs_val / ours_val:.1f}x"

    def minutes(sums):
        return f"{sums['secs'] / 60:.0f} min"

    ours, theirs = total
    overview = [
        [
            "Wall time (10 real PRs, cold build)",
            minutes(theirs),
            minutes(ours),
            f"**{less(ours['secs'], theirs['secs'])} less time ({speedup(ours['secs'], theirs['secs'])} faster)**",
        ],
        [
            "Mutants built and tested",
            number(theirs["mutants"]),
            number(ours["mutants"]),
            f"**{less(ours['mutants'], theirs['mutants'])} fewer builds**",
        ],
        [
            "Survivors you have to inspect",
            number(theirs["survivors"]),
            number(ours["survivors"]),
            f"**{less(ours['survivors'], theirs['survivors'])} fewer to read**",
        ],
        [
            "Noise (harmless or duplicate survivors)",
            number(theirs["repeats"]),
            number(ours["repeats"]),
            f"**{less(ours['repeats'], theirs['repeats'])} less noise**",
        ],
        [
            "Real missing tests found (1 run)",
            number(theirs["gaps"]),
            number(ours["gaps"]),
            f"**{number(ours['only_ours'])}** on average that rules missed",
        ],
    ]
    # The most time saved comes first.
    by_time = sorted(measured, key=lambda m: m[1]["secs"] / m[2]["secs"])
    base_times = [
        [link(change), *cells(t, o, ["secs"]), less(o["secs"], t["secs"])] for change, o, t in by_time
    ] + [["**All ten**", *(f"**{cell}**" for cell in (*cells(theirs, ours, ["secs"]), less(ours["secs"], theirs["secs"])))]]

    times = [
        [
            *row,
            speedup(o["secs"], t["secs"]),
            f"{number(o['gaps'])} / {number(t['gaps'])}",
        ]
        for row, (_, o, t) in zip(base_times[:-1], by_time)
    ] + [[
        *base_times[-1],
        f"**{speedup(ours['secs'], theirs['secs'])}**",
        f"**{number(ours['gaps'])} / {number(theirs['gaps'])}**",
    ]]

    waits = [change["wait_60_secs"] for change, _, _ in by_time]
    waited = [
        [*row, f"{wait:.0f} s", less(wait, t["secs"])] for row, wait, (_, _, t) in zip(base_times[:-1], waits, by_time)
    ] + [[*base_times[-1], f"**{sum(waits):.0f} s**", f"**{less(sum(waits), theirs['secs'])}**"]]

    summary_rows = [
        [*row, number(o["only_ours"])] for row, (_, o, _) in zip(rows(["survivors", "gaps"])[:-1], measured)
    ] + [[*rows(["survivors", "gaps"])[-1], f"**{number(ours['only_ours'])}**"]]

    def header(*names):
        return ["Change", *(f"{name}, {tool}" for name in names for tool in ("saboteur", "cargo-mutants"))]

    return {
        "overview": table(["All ten changes together", "cargo-mutants", "saboteur", "With saboteur"], overview),
        "time": table(
            ["Change", "cargo-mutants", "saboteur", "Time saved", "Speedup", "Uncaught bugs (saboteur / cargo-mutants)"],
            times,
        ),
        "wait": table(["Change", "cargo-mutants", "saboteur", "Time saved", "saboteur, LLM takes 60 s", "Time saved"], waited),
        "summary": table([*header("Survivors to read", "Real gaps"), "Gaps rules missed"], summary_rows),
        "mutants": table(header("Mutants", "Survivors", "Real survivors"), rows(["mutants", "survivors", "real"])),
    }


def main():
    check_only = "--check" in sys.argv[1:]
    tables = build(json.loads((HERE / "results.json").read_text()))
    for name in ("README.md", "docs/comparison.md"):
        path = ROOT / name
        text = path.read_text()

        def fill(found):
            return f"{found[1]}\n\n{tables[found[2]]}\n\n{found[3]}"

        updated = re.sub(r"(<!-- bench:(\w+) -->).*?(<!-- /bench:\2 -->)", fill, text, flags=re.S)
        if check_only:
            if updated != text:
                sys.exit(f"{name} is out of sync with scripts/bench/results.json; run scripts/bench/table.py")
        else:
            path.write_text(updated)


if __name__ == "__main__":
    main()
