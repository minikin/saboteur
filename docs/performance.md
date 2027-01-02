# Performance

Most of a run is your own build and tests. In `check`, the command that catches a mutant runs a second time, so that one flaky failure does not count as a kill. A third run is needed only when the first two name different failed tests. Saboteur itself takes next to nothing. These are the ways to make it faster, best first.

## Run fewer and faster tests

`test` is a list, and it stops at the first command that fails. Put a fast command for the changed module first and the full suite last, as in [`examples/rust.toml`](../examples/rust.toml). A fast command also makes the second run of each kill cheap.

Set `lazy_baseline = true` in the target when CI already runs the full suite. Saboteur then runs a later `test` command on the clean code only once a mutant needs it, so a change whose mutants all fail the fast tests never waits for the full suite. This works with `--jobs 1`. See [Configuration](config.md).

When a mutant is killed, `mutants.json` records `killer_test` (the first failed test name) and `killer_command` (the index in `test`). On retries and CI replays, saboteur runs `narrow_test` first when configured, substituting `{test}` from `killer_test`. Two kills finish without running `test`. If `narrow_test` passes, finds no tests, or flakes, saboteur falls back to `test` starting with the remembered `killer_command`.

Two runs are skipped when they cannot change the result. Once a mutant has survived, one failure is enough for the others. And `check` leaves out the last run of the clean tests, because the run fails anyway. When that confirmation run happens with `--jobs 1`, it re-runs only the `test` and `narrow_test` commands that caught a mutant, so kills from a narrow or fast module test never trigger the full suite at the end. With more than one job, it confirms every `test` command alongside any `narrow_test` that caught a mutant, which detects lasting interference between parallel jobs. `advise` never repeats a kill, and it runs the same clean confirmation when any mutant is killed or fails to build.

## Build less in Rust

Tests do not need debug information. This line in the target skips it:

```toml
env = { CARGO_PROFILE_DEV_DEBUG = "0", CARGO_PROFILE_TEST_DEBUG = "0" }
```

On a change in ripgrep, 12 mutants took 45 s in place of 51 s, and the build folder shrank from 721 MB to 407 MB.

`CARGO_ENCODED_RUSTFLAGS` in `env` replaces `build.rustflags` and every `target.*.rustflags` of your Cargo config, and also `RUSTFLAGS` from your shell. [`examples/rust.toml`](../examples/rust.toml) sets it to `--cap-lints=warn`, because a project that denies warnings would reject every mutant that leaves something unused, and nobody would see it. When your build needs other flags, such as a linker, repeat them there, with `\u001f` between two flags.

Use one build for everything. In [`examples/rust.toml`](../examples/rust.toml), `check` and both test commands build the whole workspace with the same options, so Cargo builds each mutant once.

This has a price in a workspace. All crates that depend on the change are rebuilt for each mutant, also when the fast tests of the changed crate catch it. And features are unified across the workspace, so a crate can be tested with features that it does not enable itself. For a very large workspace, or for crates that need their own features, use `-p {package}` in place of `--workspace` in `check` and in all test commands. Then the tests of other crates do not run, and a bug that only they notice counts as a survivor.

## Keep the cache

The private clone and its build stay in the cache folder, and only the first run is cold. In CI, keep the folder of `--cache-dir` between jobs.

## Test several mutants at once

`--jobs 2` tests two mutants at the same time. The default is 1, for two reasons.

**It can give a wrong result.** Tests that share a port, a database or a fixed folder can break each other, and the failure looks like a caught bug. Saboteur lowers the risk:

- Each job has its own clone and its own `TMPDIR`, and with `language = "rust"` its own build folder.
- The clean tests run in all clones at the same time before the first mutant, and the commands that caught a mutant run again after the last kill, unless `check` found a survivor. A failure is `BLOCKED`.

This finds most conflicts, but it cannot prove that there are none. Keep one job in the run that decides about a merge, unless you know that your tests can run side by side.

**It is often not faster.** Every parallel run adds up to two clean test runs and one more build for each job. Cargo and most test runners already use all cores. Warm runs on 4 cores:

| Project | Mutants tested | 1 job | 2 jobs | 4 jobs |
| --- | --- | --- | --- | --- |
| more-itertools, Python, tests on one core | 8 | 44 s | 39 s | 34 s |
| ripgrep, Rust, tests on all cores | 22 | 80 s | 70 s | not run |
| itertools, Rust, tests on all cores | 10 | 59 s | 69 s | not run |

The very first run was no faster with two jobs in any of the three, because every clone has to be built. More jobs help when the tests use one core, when there are many mutants, or when the machine has more cores. Each measurement is one run from before kills were tested twice, and the Python mutants were made by a script and not by an LLM.

## What needs no setting

Calls to the LLM run up to four at a time when a change needs more than one. Mutants that are already in the plan file start testing while new LLM calls for other files are still in flight, and retries test open survivors from the previous run first so an uncovered bug fails fast. The clones for other jobs are built while the LLM writes.
