# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `lazy_baseline = true` in a target runs later `test` commands on the clean code only when a mutant needs them, so a slow full suite is skipped when faster tests catch every mutant. It applies with `--jobs 1`.
- `check --plan-only` saves mutants without running `setup`, `check`, `test` or `narrow_test`, and ends with the verdict `PLANNED`.
- `check --replay-only` tests saved mutants and never calls the generator. A missing or stale plan ends in `BLOCKED` with the stage `plan`.
- `generator.hide_env` lists environment variables that the commands of a target do not inherit.

### Changed

- The commands of a target no longer inherit secret-looking variables from `generator.pass_env`, such as `OPENAI_API_KEY`. Set `hide_env = []` to keep them.

### Fixed

- Keep a survivor when only the whitespace of its code changed, in the same file or in another changed file. Before, such a survivor was dropped and the generator was only asked to write it again.

## [0.2.1] - 2026-12-28

### Fixed

- Preserve file timestamps when seeding parallel Rust build folders (`cp -Rcp` on macOS, `cp -Rp --reflink=auto` on Linux), so Cargo does not treat a stale build as fresh when `--jobs` increases on an existing cache.
- Re-run all `test` commands during post-run clean confirmation when `--jobs` is above 1, so lasting interference between parallel jobs is caught instead of counting as a kill.
- Clear remembered `killer_test` (and avoid re-saving that same failing narrow name) when a narrow kill fails clean confirmation, so a renamed or order-dependent test does not block later runs.
- Record a hash of `target.test` (`killer_tests_hash`) beside `killer_test` in `mutants.json` and ignore stale killer memory when `test` changes in `saboteur.toml`.

## [0.2.0] - 2026-12-28

### Added

- `narrow_test` target option with `{test}` placeholder and remembered `killer_test` and `killer_command` fields in `mutants.json`, so retries and CI replays run the last killer test first (falling back to `test` on pass or mismatch, and confirming used `narrow_test` commands on clean code).
- `saboteur generate --provider claude|codex|openai` built-in generator subcommand supporting `--model` and `SABOTEUR_MODEL`, removing the external shell script and `jq` requirement for standard providers.
- `saboteur init` to detect `Cargo.toml`, `package.json`, `pyproject.toml`, or `go.mod` and installed LLM credentials, write `saboteur.toml`, and run `saboteur baseline` automatically.
- Homebrew formula generator (`scripts/homebrew-formula.sh`) and release workflow job to publish `minikin/homebrew-tap` updates for `brew install minikin/tap/saboteur`.
- `{dir}` and `{stem}` placeholders in `check`, `test` and `normalize` commands, used by `examples/go.toml` for package-first `go test ./{dir}` runs.
- OpenAI-compatible `curl` + `jq` HTTP API generator example in `docs/generators.md`.
- Per-change mutant counts, noise breakdown and unique LLM-found gaps in the `cargo-mutants` benchmark tables.

### Changed

- `saboteur.toml` and `examples/rust.toml` configure `narrow_test` for `cargo nextest`, and `examples/*.toml` use `saboteur generate --provider claude` by default.
- Post-run clean confirmation now re-runs only the test commands that caught a mutant instead of every baseline test command.
- When a run reuses a plan file, open survivors run before other mutants, and cached mutants begin testing while new LLM calls for other files are still running.
- `saboteur.toml` and `examples/*.toml` pass `SABOTEUR_MODEL` to the generator. `examples/typescript.toml` invokes `./node_modules/.bin/*` directly and passes `--passWithNoTests` to `vitest related`.
- GitHub releases use the version's `CHANGELOG.md` section instead of auto-generated commit notes, and pull-request CI runs cancel superseded workflows.
- Re-measured all ten `cargo-mutants` benchmark changes (59% less wall time, 51% with a 60 s LLM wait) and updated the `bat 6822c4b` and wait-time notes in `README.md`, `docs/comparison.md`, and the hero images.

### Fixed

- Rust builds use an isolated folder when `.cargo/config.toml` or a relative `..` build path points outside the private clone.
- `saboteur advise` scopes test files to each target, and matches `snake_case` and `camelCase` subwords when ranking test pieces.
- JUnit XML parsing tracks nested `<testsuite>` elements, deleted comment-only files count as `"no runtime change"` when `normalize` is configured, and `.git/info/exclude` replaces its `# saboteur setup` section in place.

## [0.1.0] - 2026-12-26

First version: `saboteur baseline` and `saboteur check`, with example configs for Rust, TypeScript, Python and Go.
Saboteur and cargo-crap are required checks on its own pull requests.

### Added

- `saboteur advise` shows the LLM your tests, and lists the bugs they miss. It never fails a change.
- `--jobs` tests several mutants at once, each in its own clone. The default is 1.
- Up to four calls to the generator run at the same time when a change needs more than one, and while the clean code is built and tested. The other calls wait until the clean code passes.
- Each step and each tested mutant prints a line on stderr.
- A mutant without a clear result no longer ends the run. It is `unclear` in the report, the other mutants are tested, and the run cannot pass.
- `--base` and `--head` are optional. The default is the commits since the branch left the main branch.
- `next` in the report has the next step, the ids of the open mutants, and the command to run again.
- With `exit-code`, a JUnit XML file at `{report}` names the failed tests.
- `saboteur guide` prints a guide for coding agents that matches the installed version and needs no network.
- A kill in `check` needs two failures of the same test command, and one test must have failed twice when the tests have names. A failure that does not repeat gives `flaky: true` in the report and does not count.
- `check` skips the last clean run when a mutant survived. `kills_confirmed` in the report says whether that run happened.
- The terminal shows each open bug with its place and edit, the output of a command that blocked the run, and the next step. Verdicts are spelled as in the report, such as `SURVIVORS`.
- A `PASS` prints the number of dismissed mutants, and the changed files without a killed mutant.
- Uncommitted files give a warning.
- Equal `--base` and `--head` are an error with exit code 2.
- `--out` refuses an existing file that is not a saboteur report.
- When one LLM call fails, the answers for other files stay in the plan.
- A survivor stays open when its code moves to another changed file, or when its file is renamed.
- A changed file without a line to mutate is still built and tested beside other changes. When no test ran in its target, the run is `BLOCKED` until a reviewer dismisses the change.
- With `language = "rust"`, saboteur uses its own build folder when your Cargo settings send all builds to one folder. A build from your editor cannot replace a mutant.
- The Rust example sets `--cap-lints=warn`, so a denied warning does not reject a mutant. This replaces the `rustflags` of your Cargo config.
- The Rust example builds each mutant once, for the check and for both test commands.

[Unreleased]: https://github.com/minikin/saboteur/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/minikin/saboteur/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/minikin/saboteur/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/minikin/saboteur/releases/tag/v0.1.0
