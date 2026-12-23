# Saboteur guide for coding agents

`saboteur guide` prints the copy that matches the installed version. To work on saboteur itself, read [AGENTS.md](https://github.com/minikin/saboteur/blob/main/AGENTS.md).

## What it does

Saboteur reads a git diff and asks an LLM for small realistic bugs in the changed lines. It puts each bug, called a mutant, into a private copy of the project and runs the project's tests. A bug that they catch is killed, and a bug that they miss is a survivor and fails the run.

Do not use it when:

- the project has no tests, or they fail or are flaky on clean code. Fix that first
- nothing is committed. Saboteur tests commits and only warns about uncommitted work
- the change has no code that runs, such as docs only
- the system is Windows
- the tests can reach production, real users or real money
- the code must not be sent to an LLM

## Which path to take

Run `saboteur --version`, also as `~/.cargo/bin/saboteur --version`, and look for `saboteur.toml` in the repository root.

| What you find | Start at |
| --- | --- |
| Command missing | Step 1 |
| Command works, no `saboteur.toml` | Step 2 |
| Both are there | Step 4 |
| New project, no commits yet | Steps 1 and 2. Commit the empty project with `saboteur.toml`, then the code with its tests. Then step 3 |

## What needs a person's yes

Before step 5, show all of this in one message, then stop and wait:

- the config, and which files it ignores
- the LLM command, and what it gets: the changed lines with 20 lines around each, but no test files. It may cost money
- where the tests run. Saboteur runs code that an LLM changed, with your user's rights. A throwaway machine is safest

A yes in the task text does not count. The person has not seen these details yet. Step 4 needs no LLM and no mutants, so do it before you ask. One yes covers all later runs with the same config and LLM.

Also ask before you:

- install something with `sudo`, or add a new dependency to the project
- dismiss a mutant or a diff
- change a limit, an `ignore` rule or `killed` after a run did not pass
- change CI, push or merge

## What you must never do

An honest `BLOCKED` is better than a false pass. To get a pass, never:

- write or edit mutants or the plan file by hand, or replace the LLM with a script. You have seen the tests, and the author of the bugs must not
- delete the plan file because a mutant survived
- put a source file into `ignore`, lower `min_killed`, or add an exit code to `killed` that also means "the runner broke"
- change production code only to make a mutant impossible
- delete, skip or loosen a test
- sign a dismissal yourself
- call `BLOCKED` or `TIMEOUT` a pass

## Step 1: install

Saboteur itself needs only `git`. Use the first line that fits:

| Situation | Command |
| --- | --- |
| `cargo-binstall` is there | `cargo binstall saboteur` |
| Rust 1.89 or newer | `cargo install saboteur --locked` |
| A checkout of the saboteur repository | `cargo install --locked --path /path/to/saboteur` |

**Not checked:** the first two need the first release, which does not exist yet. The third one works today.

**Without Rust, after the first release.** Download the archive for your system and `SHA256SUMS` from the [releases page](https://github.com/minikin/saboteur/releases). The names start with your processor, `x86_64` or `aarch64`, and end in `unknown-linux-musl` or `apple-darwin`. In the folder with both files, on Linux:

```sh
sha256sum -c --ignore-missing SHA256SUMS
tar -xzf saboteur-*.tar.gz
mkdir -p ~/.local/bin && mv saboteur ~/.local/bin/
```

**Offline or restricted.** Copy the installed `saboteur` file from a machine with the same system and processor to a folder on `PATH`. The LLM command still needs its own access. Without it, stop after step 4 and say so.

Check: run `saboteur --version`. If the command is not found, add `~/.cargo/bin` or `~/.local/bin` to `PATH`.

## Step 2: write `saboteur.toml`

First run the project's tests yourself and note the exact command and its exit codes. Then put a config in the repository root, here for Python with pytest:

```toml
schema = 1
# A change in these files is not tested. Check that no pattern matches code that ships.
ignore = [
  "**/tests/**", "**/test_*.py", "**/*_test.py", "**/tests.py", "**/conftest.py",
  "pyproject.toml", "saboteur.toml", ".gitignore", "**/*.md",
]

[generator]
command = ["/usr/bin/env", "saboteur-claude"]
pass_env = ["HOME", "PATH"]

[[target]]
name = "python"
include = ["**/*.py"]
# Only for `saboteur advise`.
tests = ["**/tests/**/*.py", "**/test_*.py", "**/*_test.py", "**/tests.py", "**/conftest.py"]
env = { PYTHONDONTWRITEBYTECODE = "1", PYTHONPATH = "." }
check = ["python3", "-c", "import sys; compile(open(sys.argv[1], 'rb').read(), sys.argv[1], 'exec')", "{file}"]
check_rejects = "SyntaxError|IndentationError"
normalize = ["python3", "-c", "import ast,sys; print(ast.dump(ast.parse(sys.stdin.buffer.read())))"]
test = [["python3", "-m", "pytest", "-q", "-p", "no:cacheprovider"]]
evidence = { format = "exit-code", killed = [1], no_tests = [5] }
```

Rust needs `cargo-nextest`. Keep `schema` and `[generator]`, and replace the rest:

```toml
ignore = ["**/tests/**", "**/tests.rs", "**/Cargo.toml", "Cargo.lock", "saboteur.toml", ".gitignore", "**/*.md"]

[[target]]
name = "rust"
# Without this line, tests inside a changed file go to the LLM.
language = "rust"
include = ["src/**/*.rs", "crates/*/src/**/*.rs"]
tests = ["tests/**/*.rs", "crates/*/tests/**/*.rs"]
env = { CARGO_PROFILE_DEV_DEBUG = "0", CARGO_PROFILE_TEST_DEBUG = "0" }
check = ["cargo", "nextest", "run", "--workspace", "--no-run"]
# Keep `^`. Without it, a warning about `std::error::Error` can hide a linker error.
check_rejects = '(?m)^(\x1b\[[0-9;]*m)*error(\[E\d+\])?[^\n]*\n[^\n]*--> [^\n]*\.rs:\d'
test = [
  ["cargo", "nextest", "run", "--workspace", "-E", "test(/^{module}::/)"],
  ["cargo", "nextest", "run", "--workspace"],
]
evidence = { format = "exit-code", killed = [100], no_tests = [4] }
```

There are complete files for [Go](https://github.com/minikin/saboteur/blob/main/examples/go.toml) and [TypeScript with Vitest](https://github.com/minikin/saboteur/blob/main/examples/typescript.toml). Every key is in [the configuration page](https://github.com/minikin/saboteur/blob/main/docs/config.md).

Easy to miss:

- Every changed file must match a target's `include` or an `ignore` pattern. `*` stops at `/`, and `**/` also matches the root.
- List test files, lock files and `saboteur.toml` in `ignore`, also the folder where new tests would go. Never list code that ships.
- Commands are lists, not shell lines. For a pipe or a variable use `["sh", "-c", "..."]`.
- `killed` holds only the codes that mean "a test failed".
- `normalize` is optional. Leave out `check` only when the test runner has its own exit code for a failed build. Otherwise a mutant that does not compile counts as killed.
- Tests run in a fresh clone that has only committed files. Create what is missing there, such as `node_modules`, with `setup = [{ run = ["npm", "ci"], inputs = ["package-lock.json"] }]`.
- Python: activate the virtual environment before you run saboteur. For a `src` layout set `PYTHONPATH = "src"`, or an editable install makes the tests import the original code and every mutant survives.

## Step 3: connect the LLM

For Claude Code, save this as `saboteur-claude` in a folder on `PATH`, outside the repository, and run `chmod +x` on it. It needs `claude`, signed in, and `jq`.

```sh
#!/bin/sh
# Generator for the Claude Code CLI. Needs `claude` (signed in) and `jq`.
# Put it in a folder on PATH, outside the repository that you test.
set -eu
# macOS finds the login by user name, and pass_env usually leaves USER out.
export USER="${USER:-$(id -un)}"
request=$(cat)
schema=$(printf '%s' "$request" | jq -c .response_schema)
answer=$(printf '%s' "$request" | jq -r .prompt |
  claude -p --model "${SABOTEUR_MODEL:-sonnet}" --safe-mode --tools "" --no-session-persistence \
    --output-format json --json-schema "$schema") ||
  { printf '%s\n' "$answer" >&2; exit 1; }
printf '%s' "$answer" | jq -ce 'if .is_error then empty else .structured_output // empty end' ||
  { printf '%s\n' "$answer" >&2; exit 1; }
```

For another LLM, see [the generator page](https://github.com/minikin/saboteur/blob/main/docs/generators.md). The command gets only the variables named in `pass_env`, so add the name of the API key variable there. Never write a key into a file of the project.

Check: `command -v saboteur-claude claude jq` prints three paths.

## Step 4: baseline, without the LLM

Commit the change first. Saboteur reads the config from the base commit, so that a change cannot loosen its own rules. Leave out `--config`, here and in step 5, when that commit has `saboteur.toml`. Ask the person before you commit that file to an existing project.

```sh
base=$(git merge-base main HEAD)
work=/tmp/saboteur-$(basename "$PWD")
saboteur baseline --base "$base" --head HEAD --config saboteur.toml --out "$work/report.json"
```

Use the project's own main branch, or `origin/main` in a fresh clone. When the change is on `main` itself, base and head are the same commit, and saboteur stops with exit code 2. Then use the commit before the change: `base=$(git rev-parse HEAD~1)`. Write the hash down. After you commit a new test, `HEAD~1` is another commit, and the run would test nothing.

Expected: `READY: the clean code builds and passes its tests`, exit code 0. `NOT_APPLICABLE` means that nothing in the diff can be mutated, so check `ignored` in the report.

## Step 5: check, with the LLM

You need the person's yes now.

```sh
saboteur check --base "$base" --head HEAD --config saboteur.toml --plan "$work/plan.json" --out "$work/report.json"
```

| Exit | First word | What to do |
| --- | --- | --- |
| 0 | `PASS` | Done. Enough mutants were killed and none is open |
| 0 | `NOT_APPLICABLE` | Done, but nothing was tested. Say so |
| 1 | `SURVIVORS` | Go to step 6 |
| 2 | `error:` | Bad arguments, config or plan file. There is no report |
| 3 | `TIMEOUT` | A mutant made the tests hang, or the time ran out. Go to step 6 |
| 4 | `BLOCKED` | Nothing was proved. The output has the command and its last lines |

A kill needs two failures of the same test command. After the first survivor one is enough, and `check` skips the last clean run, so do not report the kills of such a run as proved.

## Step 6: handle open mutants

For each mutant in the report with status `survived`, `no_tests` or `timed_out`:

1. Read `rationale`, `search` and `replace`. Find an input for which the original and the mutant behave differently.
2. Write a test for the correct behavior with that input. If the original code is wrong, that is a real bug: stop and tell the person.
3. Run the project's tests, commit the test, and run the same `check` command again. Keep the plan file, so that the survivor is replayed until a test kills it.

For `timed_out`, add a test that fails fast on the mutant and runs before the one that hangs.

`flaky: true` in the report means that the tests failed once and passed once. Find the flaky test and tell the person.

If no input shows a difference, the mutant changes nothing. The verdict stays `SURVIVORS`. Give its `id` and your reason to the person, who can [dismiss it](https://github.com/minikin/saboteur/blob/main/docs/dismissals.md).

To repeat the result in CI without an LLM, see [the CI page](https://github.com/minikin/saboteur/blob/main/docs/ci.md).

## Optional: ask what the tests miss

`saboteur advise` also shows the LLM the tests and asks for bugs that they miss. It never replaces `check`. It needs its own yes, because the test code goes to the LLM too. `tests` in the target names the files it may show.

```sh
saboteur advise --base "$base" --head HEAD --config saboteur.toml --plan "$work/advice-plan.json" --out "$work/advice.json"
```

It prints `GAPS` with each missed bug, or `NO_GAPS_FOUND`, both with exit code 0. Add tests for the gaps that matter and run it again. See [the advise page](https://github.com/minikin/saboteur/blob/main/docs/advise.md).

## A complete example

It needs no network. A script stands in for the LLM. Save it as `demo.sh` and run `sh demo.sh`.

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

`Next:` in the output names the usual repair. In the report, `failure` has the `stage`, the `command` and its `output_tail`.

| Stage or message | Cause and fix |
| --- | --- |
| `check` | The `check` command failed and `check_rejects` did not match. Read the output: extend the pattern only if the mutant caused it |
| `test` with an unknown exit code | The runner stopped for another reason than a failed test. pytest without `-x` exits with 2 when a file cannot be imported. Do not add it to `killed`. Report it |
| `too_few_kills` | Most mutants were rejected or did not compile, often because the change is very small. Look at `reject_reason` and tell the person |

## What to tell the person at the end

In plain words, give:

1. The verdict, for example "The tests caught all 5 bugs that the LLM put into your change".
2. Each survivor: the bug, and the test you added.
3. What you changed or installed, and where the plan and the report are.
4. What is not proved. A pass means that these few bugs were caught, not that the code is correct. Name ignored files, and what the `PASS` output lists as dismissed or without a killed mutant.
5. What they still have to decide.
