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

    def rows(keys):
        out = []
        for change, ours, theirs in measured:
            project, commit = change["name"].rsplit("-", 1)
            link = f"[{project} {commit}](https://github.com/{change['repo']}/commit/{change['head']})"
            out.append([link, *cells(ours, theirs, keys)])
        return [*out, ["**All ten**", *(f"**{cell}**" for cell in cells(*total, keys))]]

    def saved(ours, theirs):
        return f"{1 - ours['secs'] / theirs['secs']:.0%}"

    def minutes(sums):
        return f"{sums['secs'] / 60:.0f} min"

    def useful(sums):
        return f"{number(sums['gaps'])} of {number(sums['survivors'])}"

    ours, theirs = total
    fewer = 1 - ours["survivors"] / theirs["survivors"]
    overview = [
        ["Time to test the change", minutes(theirs), minutes(ours), f"**{saved(ours, theirs)} less time**"],
        ["Survivors to read", number(theirs["survivors"]), number(ours["survivors"]), f"**{fewer:.0%} less to read**"],
        ["Survivors that show another missing test", useful(theirs), useful(ours),
         f"**{ours['gaps'] / ours['survivors']:.0%}** are worth it, not {theirs['gaps'] / theirs['survivors']:.0%}"],
        ["Missing tests found", number(theirs["gaps"]), number(ours["gaps"]), "cargo-mutants finds more"],
    ]
    times = [
        [row[0], *cells(t, o, ["secs"]), saved(o, t)] for row, (_, o, t) in zip(rows(["secs"]), measured)
    ] + [["**All ten**", *(f"**{cell}**" for cell in (*cells(theirs, ours, ["secs"]), saved(ours, theirs)))]]

    def header(*names):
        return ["Change", *(f"{name}, {tool}" for name in names for tool in ("saboteur", "cargo-mutants"))]

    return {
        "overview": table(["All ten changes together", "cargo-mutants", "saboteur", "With saboteur"], overview),
        "time": table(["Change", "cargo-mutants", "saboteur", "Time saved"], times),
        "summary": table(header("Survivors to read", "Real gaps", "Time"), rows(["survivors", "gaps", "secs"])),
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
