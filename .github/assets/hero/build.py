#!/usr/bin/env python3
"""Fill index.html with the output of real saboteur runs and write hero.html beside it.

    build.py RUNS

RUNS is what render.sh collects: check.txt and pass.txt from the terminal, report.json, and coverage.txt.
"""

import base64
import difflib
import html
import importlib.util
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent


def terminal(text, marked=None):
    """The text of a run, with the first paragraph that starts with `marked` highlighted."""
    # The highlighted block ends its own line.
    paragraphs = html.escape(text.rstrip("\n"), quote=False).split("\n\n")
    for i, paragraph in enumerate(paragraphs):
        if marked and paragraph.startswith(marked):
            paragraphs[i] = f'<span class="travel">{paragraph}</span>'
            break
    return "\n\n".join(paragraphs).replace("</span>\n", "</span>")


def diff(base, head, bug):
    """The changed function as diff rows, with one surviving bug below its line."""
    old, new = base.splitlines(), head.splitlines()
    added = set()
    for tag, _, _, start, end in difflib.SequenceMatcher(None, old, new, autojunk=False).get_opcodes():
        if tag in ("insert", "replace"):
            added.update(range(start, end))
    rows = []
    for i in range(min(added), len(new)):
        kind, sign = ("add", "+") if i in added else ("ctx", " ")
        rows.append(f'<div class="dl {kind}"><span class="ln">{i + 1}</span>'
                    f'<span class="sg">{sign}</span><code>{html.escape(new[i]) or " "}</code></div>')
        if i + 1 == bug["line"]:
            edit = f'- {bug["search"].strip()}\n+ {bug["replace"].strip()}'
            rows.append('<div class="annot"><div class="annot-head"><span class="warn-icon">!</span>'
                        f'<b>{html.escape(bug["status"])}</b></div><div class="annot-msg">{html.escape(bug["rationale"])}'
                        f'<pre>{html.escape(edit)}</pre></div></div>')
    return "".join(rows)


def coverage_badge(percent):
    """The pill of the README, once for each theme, because a screenshot cannot pick one."""
    spec = importlib.util.spec_from_file_location("render", HERE.parents[2] / "scripts" / "badges" / "render.py")
    render = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(render)
    svg = render.badge("coverage", f"{percent}%", render.coverage_color(float(percent)))
    dark = re.search(r"@media \(prefers-color-scheme:dark\)\{(.*?\})\}", svg)
    themes = {"light": "", "dark": dark.group(1)}
    return "".join(
        f'<img class="pill-{name}" alt="" src="data:image/svg+xml;base64,'
        f'{base64.b64encode((svg[:dark.start()] + rules + svg[dark.end():]).encode()).decode()}">'
        for name, rules in themes.items())


def minutes():
    """The time of cargo-mutants and saboteur for the ten changes of the benchmark, as in the README."""
    sys.path.insert(0, str(HERE.parents[2] / "scripts" / "bench"))
    import table

    measured = [table.measure(change) for change in json.loads((table.HERE / "results.json").read_text())]
    return [sum(tools[i]["secs"] for tools in measured) / 60 for i in (1, 0)]


def main(runs):
    runs = Path(runs)
    mutants = json.loads((runs / "report.json").read_text())["mutants"]
    survivors = [m for m in mutants if m["status"] == "survived"]
    bug = survivors[0]
    shop = HERE / "shop"
    page = (HERE / "index.html").read_text()
    rules, ours = minutes()
    replay = json.loads((runs / "second-report.json").read_text())["timing_ms"]["total"]
    for key, value in {
        "WRITTEN": str(len(mutants)),
        "SURVIVED": str(len(survivors)),
        "CHECK": terminal((runs / "check.txt").read_text(), f'{bug["file"]}:{bug["line"]}: survived'),
        "PASS": terminal((runs / "pass.txt").read_text()),
        "DIFF": diff((shop / "base/checkout.py").read_text(), (shop / "pr/checkout.py").read_text(), bug),
        "LESS": f"{1 - ours / rules:.0%}",
        "RULES": f"{rules:.0f}",
        "OURS": f"{ours:.0f}",
        "SHARE": f"{ours / rules:.1%}",
        "SECONDS": f"{replay / 1000:.1f}",
        "BADGE": coverage_badge((runs / "coverage.txt").read_text().strip()),
    }.items():
        page = page.replace("{{" + key + "}}", value)
    (HERE / "hero.html").write_text(page)


if __name__ == "__main__":
    main(sys.argv[1])
