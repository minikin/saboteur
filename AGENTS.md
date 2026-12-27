# Working on saboteur

This file is for agents that change saboteur itself. To use saboteur in another project, read [the agent guide](docs/agent-guide.md).

Read [CONTRIBUTING.md](CONTRIBUTING.md) first. Its rules apply to you. The two that matter most: a wrong `PASS` is the worst bug, and a new language needs config, not code.

## Layout

| Path | What is there |
| --- | --- |
| `src/main.rs` | Command line, config lookup, exit codes |
| `src/engine.rs` | One run from the diff to the report |
| `src/crew.rs`, `src/worker.rs` | Parallel jobs, and one private clone with every command that runs in it |
| `src/generator.rs` | Calls to the LLM command |
| `src/advice.rs` | Which test code `advise` shows |
| `src/plan.rs` | The prompt, and the saved mutants |
| `src/lines.rs` | Changed lines between base and head, numbered from 1 |
| `src/verdict.rs`, `src/evidence.rs`, `src/junit.rs` | What counts as a kill and as a pass, and failed test names from JUnit XML |
| `src/report.rs`, `src/summary.rs` | The JSON report, dismissals, and what is printed on stdout |
| `src/progress.rs`, `src/stop.rs` | Progress lines on stderr, and why a run ended without a verdict |
| `src/config.rs` | `saboteur.toml` |
| `src/rust_lang.rs` | The one built-in language |
| `src/repo.rs`, `src/exec.rs` | Git, the private clone, child processes |
| `tests/check.rs` | Whole runs of the binary. A new verdict or failure gets its test here |
| `tests/docs.rs` | Links, commands and the example in the documentation |
| `docs/agent-guide.md` | Also compiled into the binary for `saboteur guide` |

## Commands

| Task | Command |
| --- | --- |
| Build | `cargo build --locked` |
| All tests | `just test` |
| One test | `cargo nextest run --locked a_failing_setup_blocks` |
| Format and lint | `just lint` |
| Everything before a push | `just dev` |
| Saboteur on its own change, after a commit in `src/` | `just mutants` |

`just dev` needs `just`, `cargo-nextest`, `cargo-llvm-cov` and `cargo-crap`. Run `rustup component add llvm-tools-preview` once, or it stops and waits for an answer. `just mutants` also needs an LLM, see CONTRIBUTING.md.

When you change the command line, the config or a message, update `docs/`, `examples/` and the agent guide in the same change. Keep the guide under 2,500 words. Add a line to `CHANGELOG.md`.

## Ask the maintainer before you

- merge, push to `main`, push a tag, make a release or publish the crate. A `v*` tag starts a release
- change repository settings
- weaken a check, skip a test, dismiss a mutant or raise the CRAP limit of 15
- add a dependency, a config key or an option

Never write `mutants.json` by hand.
