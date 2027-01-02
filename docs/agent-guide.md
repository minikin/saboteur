# Saboteur guide for coding agents

`saboteur guide` prints the copy that matches the installed version. To work on saboteur itself, read [AGENTS.md](https://github.com/minikin/saboteur/blob/main/AGENTS.md).

## What it does

Saboteur reads a git diff and asks an LLM for small realistic bugs in the changed lines. It puts each bug (a mutant) into a private copy of the project and runs the tests. Caught bugs are killed; missed bugs survive and fail the run.

Do not use it when:

- the project has no tests, or they fail or flake on clean code — fix that first
- nothing is committed — saboteur tests commits and only warns about uncommitted work
- no runnable code changed (for example, docs only)
- the system is Windows
- tests can reach production, real users or real money
- the code must not be sent to an LLM

## Which path to take

Run `saboteur --version` (also try `~/.cargo/bin/saboteur --version`) and check for `saboteur.toml` in the repository root.

| What you find | Start at |
| --- | --- |
| Command missing | Step 1 |
| Command works, no `saboteur.toml` | Step 2 |
| Both are there | Step 4 |
| New project, no commits yet | Steps 1 and 2. Commit the empty project with `saboteur.toml`, then the code and tests, then step 3 |

## What needs a person's yes

Before step 5, show all of this in one message, then stop and wait:

- the config, and which files it ignores
- the LLM command, and what it receives: changed lines with 20 lines of context, no test files (may cost money)
- where tests run: saboteur runs LLM-edited code with your user's permissions, so a container or throwaway machine is safest

A "yes" in the initial task prompt does not count because the person has not seen these details yet. Step 4 uses no LLM and no mutants, so run it before asking. One yes covers later runs with the same config and LLM.

Also ask before you:

- install software with `sudo` or add a project dependency
- dismiss a mutant or a diff
- change a limit, an `ignore` rule or `killed` after a failed run
- change CI, push or merge

## What you must never do

An honest `BLOCKED` is better than a false pass. Never:

- write or edit mutants or the plan file by hand, or replace the LLM with a script — you have seen the tests, and the bug author must not
- delete the plan file because a mutant survived
- put shipping source files into `ignore`, lower `min_killed`, or add a runner-crash exit code to `killed`
- change production code only to make a mutant impossible
- delete, skip or loosen a test
- sign a dismissal yourself
- report `BLOCKED` or `TIMEOUT` as a pass

## Step 1: install

Saboteur needs only `git` at run time. Pick the first option that fits:

| Situation | Command |
| --- | --- |
| Homebrew (macOS or Linux) | `brew install minikin/tap/saboteur` |
| `cargo-binstall` installed | `cargo binstall saboteur` |
| Rust 1.89 or newer | `cargo install saboteur --locked` |
| Local saboteur checkout | `cargo install --locked --path /path/to/saboteur` |

**Without Rust.** Download your platform archive and `SHA256SUMS` from [releases](https://github.com/minikin/saboteur/releases) (`x86_64` or `aarch64`, `unknown-linux-musl` or `apple-darwin`). On Linux:

```sh
sha256sum -c --ignore-missing SHA256SUMS
tar -xzf saboteur-*.tar.gz
mkdir -p ~/.local/bin && mv saboteur ~/.local/bin/
```

**Offline or restricted.** Copy a matching `saboteur` binary onto `PATH`. If the LLM cannot be reached either, stop after step 4 and report that.

Check `saboteur --version` (add `~/.cargo/bin` or `~/.local/bin` to `PATH` if needed).

## Step 2: write `saboteur.toml`

Run `saboteur init --no-baseline` to detect `Cargo.toml`, `package.json`, `pyproject.toml`, or `go.mod` and installed LLM credentials (`claude`, `codex`, or `OPENAI_API_KEY`) and write `saboteur.toml`, then inspect the generated file. Omit `--no-baseline` to run step 4 right away (`saboteur init`).

To write or edit `saboteur.toml` by hand, run the project's tests first and note the exact command and exit codes. Here is an example for Python with pytest:

```toml
schema = 1
# A change in these files is not tested. Check that no pattern matches code that ships.
ignore = [
  "**/tests/**", "**/test_*.py", "**/*_test.py", "**/tests.py", "**/conftest.py",
  "pyproject.toml", "saboteur.toml", ".gitignore", "**/*.md",
]

[generator]
command = ["/usr/bin/env", "saboteur", "generate", "--provider", "claude"]
pass_env = ["HOME", "PATH", "USER", "SABOTEUR_MODEL"]

[[target]]
name = "python"
include = ["**/*.py"]
# Only for `saboteur advise`.
tests = ["**/tests/**/*.py", "**/test_*.py", "**/*_test.py", "**/tests.py", "**/conftest.py"]
# Use PYTHONPATH = "src" for a src/ layout, and add "--no-cov" to `test` if pytest enforces a coverage limit.
env = { PYTHONDONTWRITEBYTECODE = "1", PYTHONPATH = "." }
check = ["python3", "-c", "import sys; compile(open(sys.argv[1], 'rb').read(), sys.argv[1], 'exec')", "{file}"]
check_rejects = "SyntaxError|IndentationError"
normalize = ["python3", "-c", "import ast,sys; print(ast.dump(ast.parse(sys.stdin.buffer.read())))"]
test = [["python3", "-m", "pytest", "-q", "-p", "no:cacheprovider", "--junitxml={report}"]]
evidence = { format = "exit-code", killed = [1], no_tests = [5] }
```

Rust uses `cargo-nextest`. Keep `schema` and `[generator]`, and replace the rest:

```toml
ignore = ["**/tests/**", "**/tests.rs", "**/Cargo.toml", "Cargo.lock", "saboteur.toml", ".gitignore", "**/*.md"]

[[target]]
name = "rust"
# Without this line, tests inside a changed file go to the LLM.
language = "rust"
include = ["src/**/*.rs", "crates/*/src/**/*.rs"]
tests = ["tests/**/*.rs", "crates/*/tests/**/*.rs"]
# Denied warnings must not reject mutants. This replaces `rustflags` of the Cargo config.
env = { CARGO_PROFILE_DEV_DEBUG = "0", CARGO_PROFILE_TEST_DEBUG = "0", CARGO_ENCODED_RUSTFLAGS = "--cap-lints=warn" }
check = ["cargo", "nextest", "run", "--workspace", "--no-run"]
# Keep `^`. Without it, a warning about `std::error::Error` can hide a linker error.
check_rejects = '(?m)^(\x1b\[[0-9;]*m)*error(\[E\d+\])?[^\n]*\n[^\n]*--> [^\n]*\.rs:\d'
test = [
  ["cargo", "nextest", "run", "--workspace", "-E", "test(/^{module}::/)"],
  ["cargo", "nextest", "run", "--workspace"],
]
narrow_test = ["cargo", "nextest", "run", "--workspace", "-E", "test(={test})"]
evidence = { format = "exit-code", killed = [100], no_tests = [4] }
```

Full examples exist for [Go](https://github.com/minikin/saboteur/blob/main/examples/go.toml) and [TypeScript with Vitest](https://github.com/minikin/saboteur/blob/main/examples/typescript.toml); all keys are documented in [configuration](https://github.com/minikin/saboteur/blob/main/docs/config.md).

Easy to miss:

- Every changed file must match a target's `include` or `ignore`. `*` stops at `/`; `**/` also matches the root.
- Put test files, lock files, `saboteur.toml`, and folders for new tests in `ignore` — never code that ships.
- Commands are argv arrays, not shell strings; use `["sh", "-c", "..."]` for pipes or shell variables (never pass `{test}` to `sh -c`).
- `killed` lists only exit codes meaning "a test failed". Leave out `check` only when build failures have a distinct exit code; otherwise broken builds count as kills.
- `normalize` is optional. Commands in `check`, `test` and `normalize` can use `{file}`, `{dir}`, `{stem}`, `{loader}`, and (in `test` and `narrow_test`) `{report}`. `narrow_test` uses `{test}` to run the remembered killer test first on retries. `lazy_baseline = true` delays the clean run of later `test` commands until a mutant needs them, with `--jobs 1` only.
- Tests run in a clean clone containing only committed files. Build untracked dependencies with `setup = [{ run = ["npm", "ci"], inputs = ["package-lock.json"] }]`.
- Python: activate the virtualenv first. With an editable install on a `src/` layout, set `PYTHONPATH = "src"` so tests do not import the unmutated checkout.

## Step 3: connect the LLM

The built-in generator subcommand calls your provider without external shell scripts or `jq`:

- Claude Code CLI (default above): `saboteur generate --provider claude` (requires signed-in `claude` on `PATH`, with `pass_env = ["HOME", "PATH", "USER", "SABOTEUR_MODEL"]`)
- Codex CLI: `saboteur generate --provider codex` (requires `codex` on `PATH`, with `pass_env = ["HOME", "PATH", "USER", "CODEX_HOME", "SABOTEUR_MODEL"]`)
- OpenAI-compatible HTTP API: `saboteur generate --provider openai` (requires `curl` and `OPENAI_API_KEY`, with `pass_env = ["PATH", "OPENAI_API_KEY", "OPENAI_BASE_URL", "SABOTEUR_MODEL"]`)

Pass `--model <name>` or set `SABOTEUR_MODEL` to pick a model. For custom `command = [...]` scripts such as [`examples/saboteur-claude`](https://github.com/minikin/saboteur/blob/main/examples/saboteur-claude), see [generators](https://github.com/minikin/saboteur/blob/main/docs/generators.md). Only variables in `pass_env` reach the generator, and never write API keys into project files. Tests do not inherit secret-looking variables from `pass_env`; set `generator.hide_env` to choose them yourself. This prevents accidents only; hostile code can still find the key.

Check: `command -v saboteur claude` (or `codex`, or `curl` with `OPENAI_API_KEY` set).

## Step 4: baseline, without the LLM

Commit your change first. Saboteur reads `saboteur.toml` from the base commit so a branch cannot weaken its own rules; omit `--config` once the base commit has `saboteur.toml`. Ask before committing `saboteur.toml` to an existing repo.

```sh
work=/tmp/saboteur-$(basename "$PWD")
saboteur baseline --config saboteur.toml --out "$work/report.json"
```

By default this diffs from `origin/HEAD`, `main` or `master` to `HEAD` (shown on stderr). If you are directly on `main`, exit code 2 stops the run: pass `--base` with the full hash from `git rev-parse HEAD~1` in steps 4 and 5 (never `HEAD~1` literally, which shifts when you commit new tests).

Expected: `READY: the clean code builds and passes its tests` (exit 0). `NOT_APPLICABLE` means nothing in the diff is mutatable; inspect `ignored` in the report.

## Step 5: check, with the LLM

Requires the person's yes.

```sh
saboteur check --config saboteur.toml --plan "$work/plan.json" --out "$work/report.json"
```

| Exit | First word | What to do |
| --- | --- | --- |
| 0 | `PASS` | Done: enough mutants killed and none open |
| 0 | `NOT_APPLICABLE` | Done, but nothing was tested — report that |
| 0 | `PLANNED` | `--plan-only`: mutants saved, nothing tested; run `--replay-only` |
| 1 | `SURVIVORS` | Go to step 6 |
| 2 | `error:` | Bad arguments, config or plan file; no report written |
| 3 | `TIMEOUT` | A mutant hung or time ran out; go to step 6 |
| 4 | `BLOCKED` | Nothing proved; read the failing command and output |

Each kill requires two failures of the same test command. Once a mutant survives, repeat checks and the final clean confirmation are skipped, so do not claim kills from a `SURVIVORS` run are confirmed.

## Step 6: handle open mutants

`next` in the report gives the open mutant ids and the retry `command`. For each `survived`, `no_tests` or `timed_out` mutant:

1. Read `rationale`, `search` and `replace`, and find an input where original and mutant differ.
2. Write a test asserting the right behavior. If the original code is actually wrong, stop and report the bug.
3. Run the tests, commit the new test, and run `next.command` with the same `--plan` file so survivors stay until killed, even when only the spacing of their code changes.

For `timed_out`, add a fast-failing test that runs before the hanging one. If `flaky: true` appears, locate the flaky test and tell the person. If a mutant is truly equivalent, leave the verdict as `SURVIVORS` and give its `id` and reasoning to the person to [dismiss](https://github.com/minikin/saboteur/blob/main/docs/dismissals.md). For CI replay without an LLM, see [CI](https://github.com/minikin/saboteur/blob/main/docs/ci.md). `saboteur check --plan-only` only saves mutants and `saboteur check --replay-only` only tests them; stage `plan` means the plan is missing or stale.

## Optional: ask what the tests miss

`saboteur advise` shows test files matching `tests` to the LLM and proves which suggested bugs survive. It never replaces `check` and needs separate approval because test code is sent to the LLM:

```sh
saboteur advise --config saboteur.toml --plan "$work/advice-plan.json" --out "$work/advice.json"
```

It exits 0 with `GAPS` or `NO_GAPS_FOUND`. See [advise](https://github.com/minikin/saboteur/blob/main/docs/advise.md).

## A complete example

Runs offline with a scripted generator. Save as `demo.sh` and run `sh demo.sh`.

```sh
set -eu
demo=$(mktemp -d "${TMPDIR:-/tmp}/demo.XXXXXX")
mkdir "$demo/repo"
cd "$demo/repo"
git init -q
git config user.name demo
git config user.email demo@example.com
git config commit.gpgsign false

echo 'fee() { echo 0; }' > fee.sh
echo '. ./fee.sh' > test.sh
cat > saboteur.toml <<TOML
schema = 1
ignore = ["test.sh", "saboteur.toml"]

[generator]
command = ["$demo/generator"]

[[target]]
name = "shell"
include = ["*.sh"]
test = [["sh", "test.sh"]]
evidence = { format = "exit-code", killed = [1] }
TOML

cat > "$demo/generator" <<'SH'
#!/bin/sh
cat > /dev/null
cat <<'JSON'
{"schema": 1, "generator": "demo", "mutants": [
  {"file": "fee.sh", "search": "-lt 50", "replace": "-le 50", "rationale": "50 itself becomes free"},
  {"file": "fee.sh", "search": "echo 5", "replace": "echo 0", "rationale": "the fee is lost"}]}
JSON
SH
chmod +x "$demo/generator"
git add -A
git commit -qm 'start'

# The change: only orders below 50 are free.
echo 'fee() { if [ "$1" -lt 50 ]; then echo 0; else echo 5; fi; }' > fee.sh
cat > test.sh <<'SH'
. ./fee.sh
[ "$(fee 10)" = 0 ] || exit 1
[ "$(fee 90)" = 5 ] || exit 1
SH
git commit -qam 'charge a fee'

check() {
  saboteur check --base "$1" --head HEAD --cache-dir "$demo/cache" --plan "$demo/plan.json" --out "$demo/report.json"
}
check HEAD~1 || echo "exit code $?"

# No test uses exactly 50. Add one.
echo '[ "$(fee 50)" = 5 ] || exit 1' >> test.sh
git commit -qam 'test the limit'
check HEAD~2
```

Output, with your own hash and folder:

```text
SURVIVORS: 1 mutant(s) survived, 0 had no test

fee.sh:1: survived
  50 itself becomes free
  - -lt 50
  + -le 50

Next: write a test that fails on each of these bugs, commit it, and run the same command again with the same --plan and with --base <hash>
Report: /tmp/demo/report.json
exit code 1
PASS: 2 mutant(s) killed
Report: /tmp/demo/report.json
```

## Common failures

`Next:` names the usual repair, and `failure` in the report gives `stage`, `command` and `output_tail`.

| Stage or message | Cause and fix |
| --- | --- |
| `check` | `check` failed without matching `check_rejects`; widen `check_rejects` only if the mutant caused the error |
| Status `unclear` | Runner exited with a non-test error (for example pytest exit 2 on import error without `-x`); never add it to `killed` |
| `too_few_kills` | Too many mutants were rejected or failed to compile on a tiny diff; inspect `reject_reason` and report to the person |

## What to tell the person at the end

Summarize clearly:

1. Verdict (for example, "The tests caught all 5 bugs the LLM planted in your change").
2. Each survivor and the test added to kill it.
3. Files changed or tools installed, plus plan and report paths.
4. What is not proved: ignored files, dismissed mutants, and changed files with zero killed mutants.
5. Any remaining decisions for the person.
