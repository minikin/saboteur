# Contributing to saboteur

Saboteur decides if other people's changes may land, so a wrong `PASS` is the worst bug it can have. When a run cannot prove something, it must end in `BLOCKED`.

- **Bug fix.** Write the failing test first, then the smallest change that makes it pass.
- **New feature.** Open an issue first and describe the problem. A new language or test runner should need only config. Code for one language is the exception.

Run `just dev` before you push. It needs `just`, `cargo-nextest`, `cargo-llvm-cov` and `cargo-crap`, and it checks the format, Clippy, the tests and the CRAP score. No function may score above 15. Split it or test it, there is no list of exceptions.

## Saboteur tests itself

Every pull request that changes `src/` must pass saboteur:

1. Commit your change and run `just mutants`. It needs `claude`, `jq` and [`saboteur-claude`](examples/saboteur-claude) on your `PATH`.
2. If a mutant survives, add a test, commit, and run it again.
3. Commit `mutants.json`.

CI replays `mutants.json` without an LLM and without a secret. If the code changed after step 1, the mutants no longer fit and the check fails. CI builds saboteur from the base commit, so a change cannot approve itself.

No access to an LLM? Open the pull request anyway, and a maintainer runs these steps. CI proves that the mutants were killed, not that they were good ones, so a maintainer also reads `mutants.json` from a new contributor.

## Compare with cargo-mutants

`scripts/compare REPO BASE..HEAD` runs saboteur and cargo-mutants on one change of a Rust repository and adds a row to `compare-results/results.md`. A pull request number works in place of the range.

The table in the README comes from `scripts/bench/`. `run.py REPOS OUT` measures the ten changes again, and `table.py` writes the tables from `results.json`. Read the survivors of a new run and put your judgement of each one into `results.json`, with the reason.

## Pictures

`.github/assets/hero/render.sh` draws the picture at the top of the README from real runs. Run it when the output of `check` changes. `.github/assets/make-link-buttons.py` draws the link buttons, and the workflow `badges.yml` draws the badges.

## Tests

`tests/check.rs` runs the binary on a small shell project with a scripted generator. Add a test there for every new verdict or failure. Rules on lines, plans and verdicts also have `proptest` properties next to the code. No test needs a real LLM.

## Release

Only the maintainer releases.

1. Open a pull request that sets the version in `Cargo.toml` and `Cargo.lock`, and turns `[Unreleased]` in `CHANGELOG.md` into `[X.Y.Z] - YYYY-MM-DD` with an empty `[Unreleased]` above it.
2. After the merge, start the `release` workflow by hand on `main`. It builds and starts all four archives and releases nothing.
3. Push the signed tag `vX.Y.Z` on that commit. The workflow creates the GitHub release and installs it with `cargo binstall` on Linux and macOS.
4. When it is green, run `cargo publish --locked`. This comes last, because a published version can never be replaced.

## Fuzzing

`just fuzz TARGET SECONDS` feeds random input to one reader and stops at the first wrong answer. Run it after a change to that reader. It needs `cargo-fuzz` and a nightly toolchain, and it is not part of `just dev`. After a change to a signature in `src/`, run `just fuzz-build`, as CI does. cargo-crap skips `fuzz/`, because its code runs without coverage.

| Target | What must hold |
| --- | --- |
| `diff` | Every change of code leaves a line that can carry a mutant |
| `rust_code` | Code that runs is never taken for test code or for a change without effect |
| `test_report` | Only a clear report counts as a pass or a kill |
| `generator` | Only an exact edit on the changed lines becomes a mutant |

Turn each input it finds into a normal test, then fix the bug.
