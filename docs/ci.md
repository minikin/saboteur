# Run in CI without an LLM

The mutants are in the plan file, so CI can replay them. It needs no API key and gives the same mutants on every run.

1. Run `saboteur check` on your machine with `--plan mutants.json` and commit that file. Add `mutants.json` to `ignore` in `saboteur.toml`.
2. In CI, run the same command. Do not install the generator there. Run it on pull requests only: after a merge, main and head are the same commit, and saboteur ends with exit code 2.

A merge conflict in `mutants.json` leaves a file that is not a valid plan. Saboteur refuses it with exit code 2 and does not change it. Resolve the conflict and run step 1 again. A missing or empty file starts a new plan.

A plan fits only the exact code of the changed files, the changed lines and the generator settings. In Rust, test code inside those files may change. When one of them differs, saboteur asks for new mutants, finds no generator and ends in `BLOCKED` with exit code 4. A mutant that survives ends in `SURVIVORS` with exit code 1. Either way the job fails, so an old or missing plan cannot pass.

A kill needs two failures of the same test command, in CI too. This lowers the risk from flaky tests and does not remove it. When `mutants.json` includes `killer_test` and `killer_command` from the local run, CI runs `narrow_test` (when configured) or the remembered `test` command first instead of running the whole test list for every mutant.

CI proves that the tests kill these mutants. It cannot prove that an LLM wrote them. Someone who writes the plan by hand can fill it with easy ones, so read the plan when you do not trust the author.

This repository does it in [`ci.yml`](../.github/workflows/ci.yml) and the `mutants` recipe of the [`Justfile`](../Justfile).
