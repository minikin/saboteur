# What a verdict means

A wrong `PASS` is the worst bug that saboteur can have. When a run cannot prove something, it ends in `BLOCKED`. The table of verdicts and exit codes is in the [README](../README.md#reading-the-result).

## What you can rely on

- The clean code must build and pass before the first mutant is tested. The LLM works in the meantime. When the clean code fails, the calls are stopped, and it costs you at most four: the others wait until the clean tests pass. `saboteur baseline` finds broken code without any call.
- Each different test command runs on it once before the first mutant that needs it, so a command without `{file}` runs once. With [`lazy_baseline`](config.md), a later command that no mutant needs never runs, so a `PASS` does not show that it passes on the clean code.
- The clean code must build and pass again after the last kill, so tests that break during the run and stay broken end in `BLOCKED` and not in `PASS`. `check` skips this last run when a mutant survived, because the run fails anyway. `advise` always does it. `kills_confirmed` in the report says whether it happened.
- A kill in `check` needs two failures of the same test command. When the command passes the second time, its failure does not count and the report has `flaky: true` for this mutant. The mutant then counts as survived, unless a later command in `test` catches it. When the two runs name different failed tests, a third run decides, and one test must have failed twice. The names come from a JUnit or Jest report, or from the output of the Rust test runners. Without names, any two failures count. A `check` command that rejects a mutant runs twice as well, and a test command that crashes gets a second try. Second runs are skipped once a mutant has survived, and in `advise`. This lowers the risk from flaky tests and does not remove it.
- The private clone goes back to its state after `setup` before every `check` and `test` command. Files that git tracks are restored and new files are deleted. Files that `.gitignore` names and new files from `setup` stay, so build caches survive. A test that writes an ignored snapshot or cache can still cause a wrong kill.
- A change that only deletes code or only changes a file mode leaves no line to mutate. It is `BLOCKED` until a reviewer [dismisses](dismissals.md) it. Beside other changes, the first line of the output names such files. Their target is still built and tested on the clean code, except with commands that need `{file}` when the file is gone.
- A test command that fails on any edited file, such as `git diff --exit-code` or a format check, makes mutants look caught.
- Every changed file must match a target or an `ignore` rule. A forgotten folder blocks the run.
- Only outcomes listed in the config count. A mutant with an unknown exit code has no clear result. The clean code is tested again, the run goes on with the other mutants, and it ends in `BLOCKED`, or in `SURVIVORS` when one survived.
- `next` in the report has the next step, the ids of the open mutants, and the command to run again.
- Mutants are saved in the plan file. A retry replays them without a new LLM call, and a survivor stays until a test kills it. When only the spacing of its code changes, such as `x < 50` to `x<50`, the survivor is adapted to the new spacing. When its code moves to another changed file, it moves along. There, code with other spacing counts only when the exact text is gone from every changed file. When it fits nowhere any more, the LLM is asked to write it again. When one LLM call fails, the answers for other files stay in the plan.
- `check --plan-only` tests nothing and never gives `PASS`. `check --replay-only` never calls the generator and ends in `BLOCKED` when the plan does not fit the code. See [separate jobs](ci.md#write-and-test-mutants-in-separate-jobs).
- `--out` refuses an existing file that is not a saboteur report.
- A `PASS` also prints how many mutants a reviewer dismissed, and the changed files without a killed mutant.
- In `check`, the LLM sees only the changed code around the diff. It runs in an empty folder and never sees the tests, except for tests inside a source file when the language has no built-in support.
- `advise` shows the tests on purpose, and its mutants never count in a `check`.
- Your repository is not changed. The work happens in a private clone in the cache folder.

## Which commits are tested

A run tests the commits between the main branch and `HEAD`, and the first line of its progress on stderr names both ends. The main branch is `origin/HEAD`, or else `main` or `master`. Pass `--base` and `--head` for other commits, for example `--base HEAD~1` when you work on main itself. A name that can mean two different commits, such as a tag and a branch with the same name, is refused, so pass `refs/heads/<name>` or the full hash then. Forms such as `@{-1}` or `@{u}` are refused as well. Use a branch, a tag, a hash or `HEAD`, if needed with `~` or `^` and a number after it. Without `--config` the config is read from the base commit, so a change cannot loosen its own rules. Only commits are tested, and uncommitted files give a warning.
