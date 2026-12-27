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
command = ["/usr/bin/env", "saboteur-claude"] # an absolute path, outside the repository on purpose
pass_env = ["HOME", "PATH", "SABOTEUR_MODEL"] # it gets no other variable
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
evidence = { format = "exit-code", killed = [1], no_tests = [5] }
prompt_hints = ["One sentence about this code base"]
tests = ["tests/**/*.ts"]           # only for `advise`: test files it may show to the LLM
```

Leave out `check` only when your test runner has its own exit code for code that does not build. If it uses the same code as for a failed test, a mutant that does not even compile counts as killed. The check must build the tests too, for example `cargo test --no-run`.

In `check`, a mutant counts as killed only when the same `test` command fails twice. If it passes the second time, saboteur goes on with the next command. When no command is left, the mutant survived. A `check` command that rejects a mutant runs twice as well, and a test command that crashes gets a second try. The second run is skipped once a mutant has survived, and in `advise`. `check` does not run again in between, so a test command must work twice after one `check`.

Placeholders in `check`, `test` and `normalize`: `{file}` (relative to `root`), `{dir}` (its folder relative to `root`, or `.` at `root`), `{stem}` (its file name without the extension), `{loader}` (the file extension) and `{report}` (a path for the test report, only in `test`: the JSON file of `jest-json`, or an optional JUnit XML file with `exit-code`). With `language = "rust"` also `{package}`, `{cargo_target}` and `{module}`. `{package}` is an exact Cargo package ID with a path, not a plain name, so use it only as the value of `-p`. `{cargo_target}` is `--lib` or `--bins`.

With `language = "rust"`, saboteur keeps its builds apart from yours. When `CARGO_TARGET_DIR` or the Cargo config in your home folder sends all builds to one folder, a build from your editor could replace a mutant. So saboteur then sets `CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR` to a folder in its cache. With `--jobs` above 1 it always does, and it also sets `TMPDIR` for every command of a target. Tests that start `target/debug/<program>` do not find the program in that folder. These win over `env`. See [Performance](performance.md).
