#!/usr/bin/env python3
"""Measure saboteur and cargo-mutants on the changes in changes.json.

    run.py REPOS OUT [NAME ...]

REPOS holds a clone of each project, named like the project. OUT gets one folder for each change with the raw reports,
and a run that is already there is skipped. Needs saboteur and cargo-mutants on PATH.

Both tools start with an empty build folder and downloaded dependencies, test one mutant at a time, use the same build
settings and run `cargo test --workspace`. saboteur runs once for each recorded LLM answer in answers/.
LLM_WAIT=60 lets each answer take 60 seconds.
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ENV = {**os.environ, "CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_TEST_DEBUG": "0", "CARGO_TERM_COLOR": "never"}
WAIT = os.environ.get("LLM_WAIT", "0")
for name in ("CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "RUSTC_WRAPPER"):
    ENV.pop(name, None)

CONFIG = """schema = 1
ignore = {ignore}
[limits]
total_secs = 7200
[generator]
command = [{answer}]
[[target]]
name = "rust"
language = "rust"
include = ["**/*.rs"]
env = {{ CARGO_PROFILE_DEV_DEBUG = "0", CARGO_PROFILE_TEST_DEBUG = "0", CARGO_ENCODED_RUSTFLAGS = "--cap-lints=warn" }}
check = ["cargo", "test", "--workspace", "--no-run"]
check_rejects = '(?m)^error(\\[E\\d+\\])?[^\\n]*\\n[^\\n]*--> [^\\n]*\\.rs:\\d'
test = [["cargo", "test", "--workspace"]]
evidence = {{ format = "exit-code", killed = [101], no_tests = [] }}
"""


def git(repo, *args):
    return subprocess.run(["git", "-C", repo, *args], check=True, capture_output=True, text=True).stdout


def is_production(path):
    return path.endswith(".rs") and not re.search(r"(^|/)(tests|benches|examples)/|/tests\.rs$|(^|/)build\.rs$", path)


def timed(command, log, cwd):
    started = time.monotonic()
    with open(log, "w") as out:
        code = subprocess.run(command, cwd=cwd, env=ENV, stdout=out, stderr=subprocess.STDOUT).returncode
    return code, round(time.monotonic() - started, 1)


def run_saboteur(change, checkout, files, answer, out, work):
    production, other = files
    script = work / "generator"
    script.write_text(f"#!/bin/sh\ncat > /dev/null\nsleep {WAIT}\ncat '{answer}'\n")
    script.chmod(0o755)
    config = work / "saboteur.toml"
    config.write_text(CONFIG.format(ignore=json.dumps(other), answer=json.dumps(str(script))))
    out.mkdir(parents=True)
    code, secs = timed(
        ["saboteur", "check", "--base", change["base"], "--head", change["head"], "--config", config,
         "--cache-dir", work / "cache", "--plan", out / "plan.json", "--out", out / "report.json"],
        out / "log", checkout)
    return code, secs


def run_cargo_mutants(change, checkout, files, out, work):
    diff = work / "change.diff"
    diff.write_text(git(checkout, "diff", change["base"], change["head"], "--", *files[0]))
    out.mkdir(parents=True)
    return timed(
        ["cargo", "mutants", "--workspace", "--test-workspace=true", "--in-diff", diff, "--jobs", "1", "--no-shuffle",
         "--colors", "never", "--output", out], out / "log", checkout)


def main(repos, out, names):
    repos, out = Path(repos).resolve(), Path(out).resolve()
    for change in json.loads((HERE / "changes.json").read_text()):
        name = change["name"]
        if names and name not in names:
            continue
        repo = repos / change["repo"].split("/")[1]
        changed = git(repo, "diff", "--name-only", "--no-renames", change["base"], change["head"]).splitlines()
        files = [f for f in changed if is_production(f)], [f for f in changed if not is_production(f)]
        runs = [(f"saboteur-{i}", HERE / "answers" / f"{name}.{i}.json") for i in (1, 2, 3)] + [("cargo-mutants", None)]
        for tool, answer in runs:
            folder = out / name / tool
            if (folder / "run.json").exists():
                continue
            shutil.rmtree(folder, ignore_errors=True)
            with tempfile.TemporaryDirectory() as work:
                work = Path(work)
                checkout = work / "repo"
                subprocess.run(["git", "clone", "--quiet", "--no-checkout", repo, checkout], check=True)
                git(checkout, "checkout", "--quiet", "--detach", change["head"])
                subprocess.run(["cargo", "fetch", "--quiet"], cwd=checkout, env=ENV, check=True)
                if answer:
                    code, secs = run_saboteur(change, checkout, files, answer, folder, work)
                else:
                    code, secs = run_cargo_mutants(change, checkout, files, folder, work)
            (folder / "run.json").write_text(json.dumps({"exit": code, "secs": secs}) + "\n")
            print(name, tool, f"exit {code}, {secs} s", flush=True)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], sys.argv[3:])
