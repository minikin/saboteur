# saboteur

Mutation testing for any language. An LLM plants small bugs in the code you just changed, and your tests must catch them.

**One config file sets it up:** it names your test commands and your LLM. There are ready configs for [Python, TypeScript, Go and Rust](examples).

**Fast enough for every task, in half the time of cargo-mutants:** 13 minutes in place of 26 for ten changes in six public Rust projects, without the wait for the LLM. With a wait of 60 seconds for each change, it still takes 36% less time. [See every change](docs/comparison.md#time).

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
    <img src="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/hero-light.webp" alt="saboteur took 50% less time than cargo-mutants on ten changes in six Rust projects: 13 minutes in place of 26, without the wait for the LLM. Below, saboteur on a small Python shop whose tests cover every line and branch. In the first terminal, 4 of 5 bugs survive the tests. Beside it, the changed function with one of these bugs: an order of exactly 5000 cents is charged shipping. In the second terminal, after four more tests, the same 5 bugs are caught and the verdict is PASS">
  </picture>
</p>

<p>
  <a href="docs/agent-guide.md"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-agent-guide-dark.svg"><img alt="Guide for coding agents" src="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-agent-guide.svg"></picture></a>
  <a href="docs/comparison.md"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-comparison-dark.svg"><img alt="Compared with cargo-mutants" src="https://raw.githubusercontent.com/minikin/saboteur/main/.github/assets/link-comparison.svg"></picture></a>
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
cargo binstall saboteur          # ready binary, nothing is compiled
cargo install saboteur --locked  # from source, Rust 1.89 or newer
```

You do not need Rust. This does the same without Cargo, here for Linux on x86_64:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/minikin/saboteur/releases/latest/download/saboteur-x86_64-unknown-linux-musl.tar.gz | sudo tar xzo -C /usr/local/bin saboteur
```

The other archives end in `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` and `x86_64-apple-darwin`. Saboteur itself needs only `git` at run time. Your config names the other programs: the build and test tools of your project, and the command that calls your LLM.

## Quick start

1. **Config.** Copy the closest file from [`examples/`](examples) to `saboteur.toml` in your repository and commit it. There is one for Python, TypeScript, Go and Rust. The Rust one needs [`cargo-nextest`](https://nexte.st).
2. **LLM.** Install a generator, the command that calls your LLM. [`examples/saboteur-claude`](examples/saboteur-claude) is one in a few lines of shell. It needs `claude`, signed in, and `jq`. Copy it to a folder on your `PATH`, outside the repository, and run `chmod +x` on it.
3. **Check the setup.** This builds and tests the clean code and never calls the LLM:

   ```sh
   work=/tmp/saboteur-$(basename "$PWD")
   saboteur baseline --config saboteur.toml --out "$work/report.json"
   ```

4. **Test your change.** Commit it first, because saboteur tests commits:

   ```sh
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

Why cargo-mutants? Most projects of saboteur's author are in Rust, and cargo-mutants works only with Rust. So these numbers are from Rust projects. Saboteur works the same way in other languages, but its speed there is not measured.

**Half the time, and less than half the survivors to read.** Measured on ten changes in six public Rust projects, on the changed lines only, with the full test suite:

<!-- bench:overview -->

| All ten changes together | cargo-mutants | saboteur | With saboteur |
| --- | ---: | ---: | ---: |
| Time to test the change | 26 min | 13 min | **50% less time** |
| Survivors to read | 48 | 20 | **58% fewer** |
| Survivors that teach you nothing new | 28 | 4 | **86% fewer** |
| Missing tests found | 20 | 16 | 4 fewer, the price of the speed |

<!-- /bench:overview -->

A survivor is a bug that no test caught, and each one costs you a look. Some teach you nothing new: they change nothing for a user, or they point to a missing test that another survivor already showed.

The times are those of a CI run with a committed plan, which never calls the LLM. When the bugs are new, the LLM writes them while the clean code is built and tested. With a wait of 60 seconds in every run, saboteur took 17 min, still 36% less.

Time for each change, without the wait, the most time saved first:

<!-- bench:time -->

| Change | cargo-mutants | saboteur | Time saved |
| --- | ---: | ---: | ---: |
| [bat 9ad18d4](https://github.com/sharkdp/bat/commit/9ad18d4a0f4d0eff2dbec67a1254be5fd50a8032) | 401 s | 122 s | 69% |
| [toml ab695e6](https://github.com/toml-rs/toml/commit/ab695e6bab7e16fabb89f9624153b3d83ba361e1) | 185 s | 64 s | 65% |
| [ripgrep 109c400](https://github.com/BurntSushi/ripgrep/commit/109c400704e514fdc5cd951011b7354f3ef528a1) | 166 s | 58 s | 65% |
| [itertools 6c2e8f6](https://github.com/rust-itertools/itertools/commit/6c2e8f611d1d75ca4033dae2bc64ade8c1ac05e1) | 187 s | 80 s | 57% |
| [ripgrep 3860ead](https://github.com/BurntSushi/ripgrep/commit/3860ead1e5b8ea614ef417b28f8e0ab869ab91f4) | 155 s | 78 s | 50% |
| [toml 85761c4](https://github.com/toml-rs/toml/commit/85761c401d750cc8341f1de7d37e9f553091e8db) | 95 s | 49 s | 49% |
| [zoxide c479cc8](https://github.com/ajeetdsouza/zoxide/commit/c479cc829442f9487170c19ef8b8a73c9a781b0c) | 38 s | 23 s | 41% |
| [ripgrep 76b7708](https://github.com/BurntSushi/ripgrep/commit/76b7708a797f84a9c8c781854358dadd08ad536b) | 134 s | 94 s | 30% |
| [eza 42ffb5f](https://github.com/eza-community/eza/commit/42ffb5f583579d06ffe25dcc096306164431c550) | 98 s | 85 s | 13% |
| [bat 6822c4b](https://github.com/sharkdp/bat/commit/6822c4b22e8fda8008b1ef23a820de6e846047f6) | 110 s | 128 s | -17% |
| **All ten** | **1569 s** | **782 s** | **50%** |

<!-- /bench:time -->

On bat 6822c4b saboteur was slower. cargo-mutants had only 12 bugs to try there, against 28 on average, so a limit of five saves little. This is the likely reason, we did not measure it separately. Saboteur also found more on this change: 3 missing tests on average, cargo-mutants 1.

The time goes down because saboteur tests up to five bugs for a change, and cargo-mutants tests every place where a rule fits, 28 on average. That is also why cargo-mutants finds more, 20 missing tests against 16. We accept that on purpose: a check that takes half the time can run on every task. The two mostly find different gaps: 37 over all runs, and only 7 by both.

Classic mutation testing changes code by fixed rules: `<` becomes `<=`, or a function returns a default value. [cargo-mutants](https://crates.io/crates/cargo-mutants) does this well for Rust. It tries every place where a rule fits. An LLM reads the change and writes a few bugs that fit this code. Here is one survivor of each from [the same change in zoxide](https://github.com/ajeetdsouza/zoxide/commit/c479cc829442f9487170c19ef8b8a73c9a781b0c), and no test noticed either:

| Tool | Edit | What goes wrong |
| --- | --- | --- |
| saboteur | `rank.is_nan()` becomes `rank.is_sign_negative()` | A corrupt rank of `nan` is accepted, and that directory is sorted above all others |
| cargo-mutants | `e.kind() == io::ErrorKind::NotFound` becomes `true` | A database that cannot be read is treated as missing |

- **Numbers:** a saboteur number is the average of three runs, because an LLM writes other bugs each time. All runs used one job on 4 cores and a cold build.
- **Missing tests:** a survivor that changes nothing for a user does not count, and survivors that one test would catch count once. Claude judged them without knowing which tool made the edit, and no person has checked it.
- **A `PASS` is not a proof:** on three changes the tests caught every bug that saboteur wrote, and on two of these cargo-mutants still found a gap.

[How it was measured](docs/comparison.md) has the numbers of every change, what each tool found, the limits, and other tools.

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
