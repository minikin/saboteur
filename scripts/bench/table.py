#!/usr/bin/env python3
"""Fill the tables in README.md and docs/comparison.md from results.json.

A saboteur number is the average of its three runs. A gap is one missing test: survivors that the same test would
catch are one gap. Only survivors that change behavior count, see `survivors` in results.json.
"""

import json
import re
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
    ours = {
        "mutants": mean(r["mutants"] for r in runs),
        "survivors": mean(len(r["survivors"]) for r in runs),
        "real": mean(sum(s["real"] for s in r["survivors"]) for r in runs),
        "gaps": mean(len(gaps(r["survivors"])) for r in runs),
        "secs": mean(r["secs"] for r in runs),
    }
    theirs = {
        "mutants": rules["mutants"],
        "survivors": len(rules["survivors"]),
        "real": sum(s["real"] for s in rules["survivors"]),
        "gaps": len(gaps(rules["survivors"])),
        "secs": rules["secs"],
    }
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

    def saved(ours, theirs):
        return f"{1 - ours['secs'] / theirs['secs']:.0%}"

    def minutes(sums):
        return f"{sums['secs'] / 60:.0f} min"

    def repeats(sums):
        return sums["survivors"] - sums["gaps"]

    ours, theirs = total
    overview = [
        ["Time to test the change", minutes(theirs), minutes(ours), f"**{saved(ours, theirs)} less time**"],
        ["Survivors to read", number(theirs["survivors"]), number(ours["survivors"]),
         f"**{1 - ours['survivors'] / theirs['survivors']:.0%} fewer**"],
        ["Survivors that teach you nothing new", number(repeats(theirs)), number(repeats(ours)),
         f"**{1 - repeats(ours) / repeats(theirs):.0%} fewer**"],
        ["Missing tests found", number(theirs["gaps"]), number(ours["gaps"]), f"{number(theirs['gaps'] - ours['gaps'])} fewer, the price of the speed"],
    ]
    # The most time saved comes first.
    by_time = sorted(measured, key=lambda m: m[1]["secs"] / m[2]["secs"])
    times = [
        [link(change), *cells(t, o, ["secs"]), saved(o, t)] for change, o, t in by_time
    ] + [["**All ten**", *(f"**{cell}**" for cell in (*cells(theirs, ours, ["secs"]), saved(ours, theirs)))]]

    waits = [change["wait_60_secs"] for change, _, _ in by_time]
    waited = [
        [*row, f"{wait:.0f} s", saved({"secs": wait}, t)] for row, wait, (_, _, t) in zip(times, waits, by_time)
    ] + [[*times[-1], f"**{sum(waits):.0f} s**", f"**{saved({'secs': sum(waits)}, theirs)}**"]]

    def header(*names):
        return ["Change", *(f"{name}, {tool}" for name in names for tool in ("saboteur", "cargo-mutants"))]

    return {
        "overview": table(["All ten changes together", "cargo-mutants", "saboteur", "With saboteur"], overview),
        "time": table(["Change", "cargo-mutants", "saboteur", "Time saved"], times),
        "wait": table(["Change", "cargo-mutants", "saboteur", "Time saved", "saboteur, LLM takes 60 s", "Time saved"], waited),
        "summary": table(header("Survivors to read", "Real gaps"), rows(["survivors", "gaps"])),
        "mutants": table(header("Mutants", "Survivors", "Real survivors"), rows(["mutants", "survivors", "real"])),
    }


def main():
    tables = build(json.loads((HERE / "results.json").read_text()))
    for name in ("README.md", "docs/comparison.md"):
        path = ROOT / name
        text = path.read_text()

        def fill(found):
            return f"{found[1]}\n\n{tables[found[2]]}\n\n{found[3]}"

        text = re.sub(r"(<!-- bench:(\w+) -->).*?(<!-- /bench:\2 -->)", fill, text, flags=re.S)
        path.write_text(text)


if __name__ == "__main__":
    main()
