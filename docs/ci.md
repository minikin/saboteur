# Run in CI without an LLM

The mutants are in the plan file, so CI can replay them. It needs no API key and gives the same mutants on every run.

1. Run `saboteur check` on your machine with `--plan mutants.json` and commit that file. Add `mutants.json` to `ignore` in `saboteur.toml`.
2. In CI, run the same command. Do not install the generator there. Run it on pull requests only: after a merge, main and head are the same commit, and saboteur ends with exit code 2.

A merge conflict in `mutants.json` leaves a file that is not a valid plan. Saboteur refuses it with exit code 2 and does not change it. Resolve the conflict and run step 1 again. A missing or empty file starts a new plan.

A plan fits only the exact code of the changed files, the changed lines and the generator settings. In Rust, test code inside those files may change. When one of them differs, saboteur asks for new mutants, finds no generator and ends in `BLOCKED` with exit code 4. A mutant that survives ends in `SURVIVORS` with exit code 1. Either way the job fails, so an old or missing plan cannot pass.

A kill needs two failures of the same test command, in CI too. This lowers the risk from flaky tests and does not remove it. When `mutants.json` includes `killer_test` and `killer_command` from the local run, CI runs `narrow_test` (when configured) or the remembered `test` command first instead of running the whole test list for every mutant.

CI proves that the tests kill these mutants. It cannot prove that an LLM wrote them. Someone who writes the plan by hand can fill it with easy ones, so read the plan when you do not trust the author.

This repository does it in [`ci.yml`](../.github/workflows/ci.yml) and the `mutants` recipe of the [`Justfile`](../Justfile).

## Write and test mutants in separate jobs

When the author of a change should not choose the mutants, let a trusted job write them and another job test them. The key for the LLM then never reaches the machine that runs the tests.

1. In the trusted job, run `saboteur check --plan-only --plan /tmp/plan.json --out /tmp/plan-report.json`. It asks the LLM for mutants and saves them. It runs no `setup`, `check`, `test` or `narrow_test`. The verdict is `PLANNED` with exit code 0, which says nothing about the tests.
2. Pass the plan file to the other job and run `saboteur check --replay-only --plan /tmp/plan.json --out /tmp/report.json`. It tests these mutants and never calls the generator. When the plan is missing or does not fit the code, the run ends in `BLOCKED` with the stage `plan` and leaves the file as it is.

Both jobs need the same base, the same code and the same config. `--plan-only` reuses a plan that fits, so keep one plan per pull request outside the repository, and the same code gets the same mutants.

- `--replay-only` records survivors and killing tests in the plan file. Hand that file, or only those marks, back to the next `--plan-only`, so that survivors stay when the code changes.
- `--replay-only` cannot ask for replacements. `--plan-only` asks for more mutants while a target has fewer usable ones than `min_killed`, and lists the rejected ones in its report. Mutants that fail to build still count as usable there, so `--replay-only` can end in `too_few_kills`. Ask for more than `min_killed` in `mutants_per_call`.
- Read `outdated_survivors` in the `--plan-only` report. The `--replay-only` run after it no longer lists them.
- `--plan-only` still runs `normalize`, in a clone without `setup`. Use a program installed outside the repository. With `language = "rust"` and no `normalize`, it runs no code of the change.
- Take the workflow, the config and the plan from a place that the author cannot change. Anyone who can write the plan file can choose the mutants.
- Exit code 0 of `--plan-only` is not a pass. Decide about a merge only on the result of `--replay-only`.
