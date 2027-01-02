# Configuration

Everything saboteur knows about a project is in `saboteur.toml`. Unknown keys are an error.

```toml
schema = 1
ignore = ["docs/**", "**/*.md"]     # changed files that need no mutants

[limits]                            # all optional, defaults shown
baseline_secs = 1800                # setup, build and tests of the clean code
total_secs = 1500                   # everything after that
mutant_floor_secs = 60              # a mutant's tests get 3 times the clean run, and at least this
min_killed = 2                      # for each target, or fewer when fewer lines changed
prompt_bytes = 26000
test_bytes = 60000                  # only for `advise`: the most test code in one request
mutants_per_call = 5
max_generator_calls = 12

[generator]
command = ["/usr/bin/env", "saboteur", "generate", "--provider", "claude"] # an absolute path, outside the repository on purpose
pass_env = ["HOME", "PATH", "USER", "SABOTEUR_MODEL"] # it gets no other variable
# hide_env = ["OPENAI_API_KEY"]     # optional, hidden from the commands of every target [default: secret-looking names in pass_env]
timeout_secs = 300

[[target]]                          # the first target that matches a file is used
name = "api"
root = "services/api"               # commands run here, and paths below are relative to it
include = ["src/**/*.ts"]           # `*` stops at `/`
env = { CI = "1" }
setup = [{ run = ["npm", "ci"], inputs = ["package-lock.json"] }]
check = ["./node_modules/.bin/tsc", "--noEmit"] # optional, drops mutants that do not compile, see below
check_rejects = 'error TS\d+'       # output that blames the mutant and not the machine
normalize = ["..."]                 # optional, reads code on stdin and prints it without comments and spacing
test = [["..."], ["..."]]           # run in order until one fails, see below
lazy_baseline = false               # optional, `true` delays the clean run of later `test` commands, see below
narrow_test = ["..."]               # optional, runs first on retries and CI replays with `{test}`
evidence = { format = "exit-code", killed = [1], no_tests = [5] }
prompt_hints = ["One sentence about this code base"]
tests = ["tests/**/*.ts"]           # only for `advise`: test files it may show to the LLM
```

The commands of a target inherit the environment, except `GIT_*` variables and those in `generator.hide_env`. Without `hide_env`, saboteur hides every variable in `pass_env` whose name contains `KEY`, `TOKEN`, `SECRET`, `PASSWORD`, `PASSWD`, `CREDENTIAL`, `AUTH` or `BEARER`, in any case. A list in `hide_env` replaces that choice and may name variables outside `pass_env`. `hide_env = []` hides none. See [Generators](generators.md#keep-keys-away-from-tests).

Leave out `check` only when your test runner has its own exit code for code that does not build. If it uses the same code as for a failed test, a mutant that does not even compile counts as killed. The check must build the tests too, for example `cargo test --no-run`.

In `check`, a mutant counts as killed only when the same `test` command fails twice. If it passes the second time, saboteur goes on with the next command. When no command is left, the mutant survived. A `check` command that rejects a mutant runs twice as well, and a test command that crashes gets a second try. The second run is skipped once a mutant has survived, and in `advise`. `check` does not run again in between, so a test command must work twice after one `check`.

Normally every `test` command runs on the clean code before the first mutant. With `lazy_baseline = true`, saboteur stops there after the first command that ran a test. A later command runs on the clean code once, just before the first mutant that needs it, and never when no mutant gets that far. That clean run counts against `baseline_secs`. Use this only when something else, such as CI, runs the full suite, because a later command that fails on the clean code goes unnoticed when the earlier ones catch every mutant. `saboteur baseline`, `--jobs` above 1, targets in which no line can be mutated, and the clean run after an unclear result still run every command.

When `narrow_test` is set and `mutants.json` remembers `killer_test` from a previous kill, saboteur runs `narrow_test` before `test`. It must include `{test}` (and `{report}` as well when `evidence.format` is `"jest-json"`), and it must select only from the same tests that `test` runs (never a wider set such as ignored or nightly tests). Changing `test` in `saboteur.toml` invalidates remembered `killer_test` entries (the hash covers the `test` command list, not the contents of scripts those commands invoke). Two failures of `narrow_test` kill the mutant without running `test`, and clean confirmation at the end re-runs the used `narrow_test` commands too. If `narrow_test` passes, finds no tests, or cannot expand `{test}`, saboteur falls back to `test`, trying any remembered `killer_command` index first.

`{test}` receives the remembered killer name directly inside `argv` elements with no shell interpolation:

- With `language = "rust"` (`cargo nextest` or `cargo test`), `{test}` is the test path with the binary or file prefix stripped (for example `module::test_name`, suitable for `cargo nextest run --locked -E 'test(={test})'`). Doctest and should-panic labels containing `" - "` are skipped and fall back to `test`.
- With JUnit XML (`{report}` under `exit-code`), `{test}` is `failed_tests[0]` verbatim (`suite::class::name`, `class::name`, or `name`).
- With `jest-json`, `{test}` is `failed_tests[0]` verbatim (`suite_name::full_name`).

Never invoke `narrow_test` through a shell such as `["sh", "-c", "... {test} ..."]`. Test names come from runner output or XML reports, so passing `{test}` to a shell risks shell injection or word splitting.

Placeholders in `check`, `test` and `normalize`: `{file}` (relative to `root`), `{dir}` (its folder relative to `root`, or `.` at `root`), `{stem}` (its file name without the extension), `{loader}` (the file extension) and `{report}` (a path for the test report, only in `test` and `narrow_test`: the JSON file of `jest-json`, or an optional JUnit XML file with `exit-code`). With `language = "rust"` also `{package}`, `{cargo_target}` and `{module}`. `{package}` is an exact Cargo package ID with a path, not a plain name, so use it only as the value of `-p`. `{cargo_target}` is `--lib` or `--bins`. `{test}` is only for `narrow_test`.

With `language = "rust"`, saboteur keeps its builds apart from yours. When `CARGO_TARGET_DIR` or the Cargo config in your home folder sends all builds to one folder, a build from your editor could replace a mutant. So saboteur then sets `CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR` to a folder in its cache. With `--jobs` above 1 it always does, and it also sets `TMPDIR` for every command of a target. Tests that start `target/debug/<program>` do not find the program in that folder. These win over `env`. See [Performance](performance.md).
