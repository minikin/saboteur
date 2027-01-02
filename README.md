# saboteur

Mutation testing for any language. An LLM plants small bugs in the code you just changed, and your tests must catch them.

**One config file sets it up:** it names your test commands and your LLM. There are ready configs for [Python, TypeScript, Go and Rust](examples).

**Fast enough for every task, in less than half the time of cargo-mutants:** 16 minutes in place of 40 across ten real changes in six public Rust projects (**59% less time**), with 82% fewer mutant builds and 86% less noise to inspect. With a 60-second wait for the LLM on every change, it still takes **51% less time**. [See the benchmark](#compared-with-cargo-mutants).

<p align="center">
  <a href="https://crates.io/crates/saboteur"><img src="https://raw.githubusercontent.com/minikin/saboteur/badges/crates.svg" alt="crates.io version"></a>
  <a href="https://github.com/minikin/saboteur/actions/workflows/ci.yml"><img src="https://raw.githubusercontent.com/minikin/saboteur/badges/ci.svg" alt="CI"></a>
  <a href="https://github.com/minikin/saboteur/actions/workflows/ci.yml"><img src="https://raw.githubusercontent.com/minikin/saboteur/badges/coverage.svg" alt="coverage"></a>
  <a href="https://github.com/minikin/cargo-crap"><img src="https://raw.githubusercontent.com/minikin/saboteur/badges/crap.svg" alt="CRAP score"></a>
  <a href="LICENSE"><img src="https://raw.githubusercontent.com/minikin/saboteur/badges/license.svg" alt="license"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/hero-dark.webp">
    <img src="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/hero-light.webp" alt="saboteur took 59% less time than cargo-mutants on ten changes in six Rust projects: 16 minutes in place of 40, without the wait for the LLM. Below, saboteur on a small Python shop whose tests cover every line and branch. In the first terminal, 4 of 5 bugs survive the tests. Beside it, the changed function with one of these bugs: an order of exactly 5000 cents is charged shipping. In the second terminal, after four more tests, the same 5 bugs are caught and the verdict is PASS">
  </picture>
</p>

<p>
  <a href="docs/agent-guide.md"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-agent-guide-dark.svg"><img alt="Guide for coding agents" src="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-agent-guide.svg"></picture></a>
  <a href="#compared-with-cargo-mutants"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-comparison-dark.svg"><img alt="Compared with cargo-mutants" src="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-comparison.svg"></picture></a>
  <a href="docs/ci.md"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-ci-dark.svg"><img alt="CI without an LLM" src="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-ci.svg"></picture></a>
</p>

Coverage tells you which lines your tests run. It does not tell you whether they would notice a bug there. Saboteur checks that: it reads a git diff, asks an LLM for small realistic bugs in the changed lines, and runs your tests against each one. When the tests still pass, the bug survived and the run fails.

Your language, test runner and LLM are commands in one config file, not code in this tool. [Add a language](docs/languages.md) shows how to write one.

## Fast on every task, thorough once a week

Mutation testing takes a lot of time, because each bug needs its own build and test run. Saboteur makes a deliberate choice: it tests a few realistic bugs in the lines you just changed. It finds less than a tool that tries everything, and it is fast enough to run all the time.

| | saboteur | cargo-mutants |
| --- | --- | --- |
| Languages | Any | Rust |
| Run it | For every task and every pull request | On a large project, about once a week |
| It tests | Up to five bugs in the changed lines | Every place where a rule fits, also in the whole project |
| You get | An answer in half the time, measured on Rust | More missing tests |

In a Rust project, use both: saboteur saves time each day, and cargo-mutants finds what it missed. [The measured numbers](#compared-with-cargo-mutants) are below.

## Two commands

| | `saboteur check` | `saboteur advise` |
| --- | --- | --- |
| Question | Do the tests catch ordinary bugs? | What do the tests miss? |
| The LLM sees your tests | Never | Yes |
| Fails a change | Yes | Never |
| Use it | On every pull request | On your machine, for ideas |

## Give this to your coding agent

Open your agent in your project, replace the task line and paste this:

```text
Read all of https://raw.githubusercontent.com/minikin/saboteur/main/docs/agent-guide.md and follow it in this project.
If saboteur is already installed, `saboteur guide` prints the same guide offline.

My task: <for example: check that my tests would catch bugs in my last commit>

Before the first run that calls an LLM, show me the config, which code goes to which LLM, and where the tests will run. Then wait for my yes.
```

You still have to say yes to that run, and to any mutant the agent wants to dismiss. To set it up yourself, read [Install](#install) and [Quick start](#quick-start).

## Install

```sh
brew install minikin/tap/saboteur  # Homebrew on macOS or Linux
cargo binstall saboteur            # ready binary, nothing is compiled
cargo install saboteur --locked    # from source, Rust 1.89 or newer
```

You do not need Rust. This does the same without Homebrew or Cargo, here for Linux on x86_64:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/minikin/saboteur/releases/latest/download/saboteur-x86_64-unknown-linux-musl.tar.gz | sudo tar xzo -C /usr/local/bin saboteur
```

The other archives end in `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` and `x86_64-apple-darwin`. Saboteur itself needs only `git` at run time. Your config names the other programs: the build and test tools of your project, and the command that calls your LLM.

## Quick start

1. **Initialize and check the baseline.** Run `saboteur init` in your repository. It detects `Cargo.toml`, `package.json`, `pyproject.toml`, or `go.mod`, picks an installed provider (`claude`, `codex`, or `OPENAI_API_KEY`) for the built-in `saboteur generate` command, writes `saboteur.toml`, and runs `saboteur baseline` to verify your clean build and tests without calling an LLM:

   ```sh
   saboteur init
   ```

   To configure by hand instead, copy the closest file from [`examples/`](examples) to `saboteur.toml` (the Rust one needs [`cargo-nextest`](https://nexte.st)). Any custom `[generator]` `command = [...]` works too, such as [`examples/saboteur-claude`](examples/saboteur-claude) or the scripts in [Write a generator](docs/generators.md). Commit `saboteur.toml` when ready.

2. **Test your change.** Commit it first, because saboteur tests commits:

   ```sh
   work=/tmp/saboteur-$(basename "$PWD")
   saboteur check --config saboteur.toml --plan "$work/plan.json" --out "$work/report.json"
   ```

Leave out `--config` once the base commit has `saboteur.toml`. The config is then read from there, so a change cannot loosen its own rules. Keep the plan and the report outside the repository, because a committed copy blocks the next run.

A run tests the commits between the main branch and `HEAD`. Pass `--base` and `--head` for others, for example `--base HEAD~1` when you work on main itself. [Which commits are tested](docs/verdicts.md#which-commits-are-tested) has the rules for names.

## Reading the result

A survivor is a bug that your tests did not notice. This change makes orders below 50 free, and no test uses exactly 50:

```text
SURVIVORS: 1 mutant(s) survived, 0 had no test

fee.sh:1: survived
  50 itself becomes free
  - -lt 50
  + -le 50

Next: write a test that fails on each of these bugs, commit it, and run the same command again with the same --plan and with --base <hash>
Report: /tmp/demo/report.json
```

First comes what goes wrong for a user, then the edit. Write a test that fails on it, commit, and run the same command again. The bugs are saved in the plan file, so a retry needs no LLM call, and a survivor stays until a test kills it.

| Exit | Verdict | Meaning |
| --- | --- | --- |
| 0 | `PASS` | Enough mutants were killed and none is open |
| 0 | `NOT_APPLICABLE` | No production code changed what runs, or a reviewer dismissed the change |
| 0 | `READY` | `baseline` only: the clean code builds and passes |
| 0 | `PLANNED` | `check --plan-only` only: the mutants are saved and none was tested |
| 0 | `GAPS`, `NO_GAPS_FOUND` | `advise` only: the tests missed a bug, or caught all bugs of this run |
| 1 | `SURVIVORS` | The tests missed a mutant, or no test ran for it. Add a test |
| 2 | | Bad arguments, config or plan file, or base and head are the same commit. There is no report |
| 3 | `TIMEOUT` | A mutant made the tests hang |
| 4 | `BLOCKED` | The run proves nothing. `failure` in the report names the stage and the command |

[What a verdict means](docs/verdicts.md) lists what saboteur guarantees and what it cannot.

## Add it to CI

CI replays bugs that you committed, so it needs no LLM and no key:

1. Add `mutants.json` to `ignore` in `saboteur.toml`, and get that to your main branch.
2. On your branch, run `saboteur check --plan mutants.json --out /tmp/report.json`, close the gaps, and commit `mutants.json`.
3. Let CI run the same command on each pull request:

```yaml
# .github/workflows/saboteur.yml
name: saboteur

on: pull_request

permissions:
  contents: read

jobs:
  saboteur:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
        with:
          ref: ${{ github.event.pull_request.head.sha }}
          fetch-depth: 0
      - uses: cargo-bins/cargo-binstall@main
      - run: cargo binstall --no-confirm saboteur
      # Install here what your tests need.
      - run: saboteur check --plan mutants.json --out /tmp/report.json
```

When the code changed after step 2, the bugs no longer fit and the job fails. An old plan cannot pass. [Run in CI without an LLM](docs/ci.md) has the details.

## Compared with cargo-mutants

Why cargo-mutants? Most projects of saboteur's author are in Rust, and [cargo-mutants](https://crates.io/crates/cargo-mutants) is the standard mutation tester for Rust. Saboteur works the same way in other languages, and these numbers come from ten real pull-request changes across six public Rust repositories, mutating only the changed lines and running the full test suite from a cold build:

<!-- bench:overview -->

| All ten changes together | cargo-mutants | saboteur | With saboteur |
| --- | ---: | ---: | ---: |
| Wall time (10 real PRs, cold build) | 40 min | 16 min | **59% less time (2.4x faster)** |
| Mutants built and tested | 276 | 49 | **82% fewer builds** |
| Survivors you have to inspect | 48 | 20 | **58% fewer to read** |
| Noise (harmless or duplicate survivors) | 28 | 4 | **86% less noise** |
| Real missing tests found (1 run) | 20 | 16 | **10.3** on average that rules missed |

<!-- /bench:overview -->

A survivor is a bug that no test caught, and each one costs your attention. **Noise** is every survivor that does not give you a new test to write: for cargo-mutants, 15 harmless edits that change no observable behavior plus 13 duplicate survivors pointing to an already-reported gap (28 of 48); for saboteur, 3.7 harmless edits and 0.3 duplicates (4 of 20).

The two tools also find mostly different gaps. Across all three saboteur runs and cargo-mutants there were 37 distinct missing tests: saboteur found 24, cargo-mutants found 20, and only 7 were found by both — **17 missing tests were found only by saboteur** (10.3 in an average single run).

Wall times are for a replay with a committed plan, which makes no LLM call. On a first run, the LLM generates mutants in parallel while the clean code builds and passes its tests: even adding a 60-second LLM wait on every change, saboteur took 19 min (51% less than cargo-mutants).

Per-change breakdown, most time saved first:

<!-- bench:time -->

| Change | cargo-mutants | saboteur | Time saved | Speedup | Uncaught bugs (saboteur / cargo-mutants) |
| --- | ---: | ---: | ---: | ---: | ---: |
| [itertools 6c2e8f6](https://github.com/rust-itertools/itertools/commit/6c2e8f611d1d75ca4033dae2bc64ade8c1ac05e1) | 534 s | 112 s | 79% | 4.8x | 0 / 1 |
| [bat 9ad18d4](https://github.com/sharkdp/bat/commit/9ad18d4a0f4d0eff2dbec67a1254be5fd50a8032) | 550 s | 156 s | 72% | 3.5x | 1.7 / 3 |
| [ripgrep 109c400](https://github.com/BurntSushi/ripgrep/commit/109c400704e514fdc5cd951011b7354f3ef528a1) | 209 s | 65 s | 69% | 3.2x | 2 / 4 |
| [toml ab695e6](https://github.com/toml-rs/toml/commit/ab695e6bab7e16fabb89f9624153b3d83ba361e1) | 239 s | 78 s | 67% | 3.0x | 0 / 0 |
| [toml 85761c4](https://github.com/toml-rs/toml/commit/85761c401d750cc8341f1de7d37e9f553091e8db) | 139 s | 66 s | 52% | 2.1x | 0.3 / 1 |
| [ripgrep 3860ead](https://github.com/BurntSushi/ripgrep/commit/3860ead1e5b8ea614ef417b28f8e0ab869ab91f4) | 199 s | 96 s | 52% | 2.1x | 0 / 1 |
| [zoxide c479cc8](https://github.com/ajeetdsouza/zoxide/commit/c479cc829442f9487170c19ef8b8a73c9a781b0c) | 60 s | 31 s | 48% | 1.9x | 2.7 / 6 |
| [ripgrep 76b7708](https://github.com/BurntSushi/ripgrep/commit/76b7708a797f84a9c8c781854358dadd08ad536b) | 171 s | 111 s | 35% | 1.5x | 2 / 2 |
| [eza 42ffb5f](https://github.com/eza-community/eza/commit/42ffb5f583579d06ffe25dcc096306164431c550) | 140 s | 96 s | 31% | 1.5x | 4.3 / 1 |
| [bat 6822c4b](https://github.com/sharkdp/bat/commit/6822c4b22e8fda8008b1ef23a820de6e846047f6) | 145 s | 169 s | -17% | 0.9x | 3 / 1 |
| **All ten** | **2386 s** | **980 s** | **59%** | **2.4x** | **16 / 20** |

<!-- /bench:time -->

Why was `bat 6822c4b` 24 seconds slower? For an apples-to-apples test, the benchmark ran `cargo test --workspace` without a module-first filter. Killed mutants stopped at the first failing unit-test binary in under a second, while every surviving mutant had to run `bat`'s full integration and doctest suite (`4 survivors = 186 s`, `3 survivors = 167 s`, `2 survivors = 155 s`). Saboteur ran slower there because 3 of its 5 mutants survived — uncovering **3 real missing tests** against **1** for cargo-mutants. With [`examples/rust.toml`](examples/rust.toml) (warm cache + module-first `cargo nextest`), local reruns take seconds.

Classic mutation testing changes code by fixed rules (`<` becomes `<=`, or a function returns a default value), trying every place where a rule fits (28 per change on average). Saboteur asks an LLM for up to five targeted bugs in the diff. Here is one survivor from each on [the same change in zoxide](https://github.com/ajeetdsouza/zoxide/commit/c479cc829442f9487170c19ef8b8a73c9a781b0c), where no test noticed either:

| Tool | Edit | What goes wrong |
| --- | --- | --- |
| saboteur | `rank.is_nan()` becomes `rank.is_sign_negative()` | A corrupt rank of `nan` is accepted, and that directory is sorted above all others |
| cargo-mutants | `e.kind() == io::ErrorKind::NotFound` becomes `true` | A database that cannot be read is treated as missing |

- **Numbers:** each saboteur number is the average of three runs, because an LLM writes different bugs each time. All runs used one job on 4 cores and an empty build folder.
- **Missing tests:** harmless edits do not count, and survivors that one test would catch count once. Claude judged every survivor blind to which tool produced it, and no person has checked the judgements yet.
- **A `PASS` is not a proof:** on three changes the tests caught every bug that saboteur wrote, and on two of these cargo-mutants still found a gap.

[Full data and methodology](docs/comparison.md) covers every change, what each tool found, the limits, and other tools.

## Find gaps in your tests

`saboteur advise` shows the LLM your tests and asks for bugs that they miss. Then it proves each one by running the tests. It never fails a change:

```sh
saboteur advise --config saboteur.toml --plan "$work/advice-plan.json" --out "$work/advice.json"
```

[Find gaps in your tests](docs/advise.md) shows the output and how to read it.

## Safety

Saboteur runs your build and your tests on code that an LLM changed. A mutant can delete the wrong folder or call the wrong service. Run it where your tests may do anything: a container or a throwaway machine, without production credentials.

Saboteur runs on Linux and macOS. Windows is not supported.

## Where the idea comes from

Saboteur follows ACH, the system in Meta's paper [Mutation-Guided LLM-based Test Generation at Meta](https://arxiv.org/abs/2501.12862): a few specific mutants from an LLM in place of many generic ones. Meta ran it on 10,795 Kotlin classes, and engineers in its trials accepted 73% of the tests it led to. ACH also writes the tests. Saboteur does not. It gives a verdict on yours. Mutating only the lines of a change is how [Google](https://arxiv.org/abs/2102.11378) made mutation testing practical in code review.

It also tests itself. A run over all 3,000 lines of its own code made 35 mutants. The tests killed 12 and missed 23, although 48 tests passed and no function had a CRAP score above 15. After 12 more tests the same 35 mutants are all killed. Every pull request that changes the code now has to [pass saboteur](CONTRIBUTING.md#saboteur-tests-itself).

## Documentation

- Start: [guide for coding agents](docs/agent-guide.md), the whole way from install to verdict, also printed by `saboteur guide`.
- Guides: [run in CI without an LLM](docs/ci.md),
  [find gaps in your tests](docs/advise.md),
  [mutants that change nothing](docs/dismissals.md),
  [make it faster](docs/performance.md).
- Extend it: [add a language](docs/languages.md),
  [write a generator](docs/generators.md) for your LLM.
- Reference: [configuration](docs/config.md),
  [what a verdict means](docs/verdicts.md).
- Background: [comparison with cargo-mutants and other tools](docs/comparison.md).

## License

MIT. See the [LICENSE](LICENSE) file.
