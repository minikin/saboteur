# Comparison with cargo-mutants

[cargo-mutants](https://crates.io/crates/cargo-mutants) changes Rust code by fixed rules. Saboteur asks an LLM for bugs. This page measures both on the same ten changes from six public Rust projects.

Saboteur needed half the time and left 20 survivors to read in place of 48. cargo-mutants found more missing tests in one run, 20 against 16. The two mostly find different ones, so neither replaces the other.

## Results

How many survivors you have to read, how many different tests they show to be missing, and how long a run takes:

<!-- bench:summary -->

| Change | Survivors to read, saboteur | Survivors to read, cargo-mutants | Real gaps, saboteur | Real gaps, cargo-mutants | Time, saboteur | Time, cargo-mutants |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [bat 6822c4b](https://github.com/sharkdp/bat/commit/6822c4b22e8fda8008b1ef23a820de6e846047f6) | 3 | 1 | 3 | 1 | 128 s | 110 s |
| [bat 9ad18d4](https://github.com/sharkdp/bat/commit/9ad18d4a0f4d0eff2dbec67a1254be5fd50a8032) | 1.7 | 5 | 1.7 | 3 | 122 s | 401 s |
| [eza 42ffb5f](https://github.com/eza-community/eza/commit/42ffb5f583579d06ffe25dcc096306164431c550) | 4.3 | 4 | 4.3 | 1 | 85 s | 98 s |
| [itertools 6c2e8f6](https://github.com/rust-itertools/itertools/commit/6c2e8f611d1d75ca4033dae2bc64ade8c1ac05e1) | 0 | 1 | 0 | 1 | 80 s | 187 s |
| [ripgrep 109c400](https://github.com/BurntSushi/ripgrep/commit/109c400704e514fdc5cd951011b7354f3ef528a1) | 2.3 | 11 | 2 | 4 | 58 s | 166 s |
| [ripgrep 3860ead](https://github.com/BurntSushi/ripgrep/commit/3860ead1e5b8ea614ef417b28f8e0ab869ab91f4) | 0 | 1 | 0 | 1 | 78 s | 155 s |
| [ripgrep 76b7708](https://github.com/BurntSushi/ripgrep/commit/76b7708a797f84a9c8c781854358dadd08ad536b) | 2 | 2 | 2 | 2 | 94 s | 134 s |
| [toml 85761c4](https://github.com/toml-rs/toml/commit/85761c401d750cc8341f1de7d37e9f553091e8db) | 1.7 | 4 | 0.3 | 1 | 49 s | 95 s |
| [toml ab695e6](https://github.com/toml-rs/toml/commit/ab695e6bab7e16fabb89f9624153b3d83ba361e1) | 0 | 1 | 0 | 0 | 64 s | 185 s |
| [zoxide c479cc8](https://github.com/ajeetdsouza/zoxide/commit/c479cc829442f9487170c19ef8b8a73c9a781b0c) | 5 | 18 | 2.7 | 6 | 23 s | 38 s |
| **All ten** | **20** | **48** | **16** | **20** | **782 s** | **1569 s** |

<!-- /bench:summary -->

And the mutants behind these numbers:

<!-- bench:mutants -->

| Change | Mutants, saboteur | Mutants, cargo-mutants | Survivors, saboteur | Survivors, cargo-mutants | Real survivors, saboteur | Real survivors, cargo-mutants |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [bat 6822c4b](https://github.com/sharkdp/bat/commit/6822c4b22e8fda8008b1ef23a820de6e846047f6) | 5 | 12 | 3 | 1 | 3 | 1 |
| [bat 9ad18d4](https://github.com/sharkdp/bat/commit/9ad18d4a0f4d0eff2dbec67a1254be5fd50a8032) | 5 | 32 | 1.7 | 5 | 1.7 | 4 |
| [eza 42ffb5f](https://github.com/eza-community/eza/commit/42ffb5f583579d06ffe25dcc096306164431c550) | 5 | 14 | 4.3 | 4 | 4.3 | 4 |
| [itertools 6c2e8f6](https://github.com/rust-itertools/itertools/commit/6c2e8f611d1d75ca4033dae2bc64ade8c1ac05e1) | 5 | 35 | 0 | 1 | 0 | 1 |
| [ripgrep 109c400](https://github.com/BurntSushi/ripgrep/commit/109c400704e514fdc5cd951011b7354f3ef528a1) | 5 | 34 | 2.3 | 11 | 2.3 | 10 |
| [ripgrep 3860ead](https://github.com/BurntSushi/ripgrep/commit/3860ead1e5b8ea614ef417b28f8e0ab869ab91f4) | 5 | 35 | 0 | 1 | 0 | 1 |
| [ripgrep 76b7708](https://github.com/BurntSushi/ripgrep/commit/76b7708a797f84a9c8c781854358dadd08ad536b) | 5 | 22 | 2 | 2 | 2 | 2 |
| [toml 85761c4](https://github.com/toml-rs/toml/commit/85761c401d750cc8341f1de7d37e9f553091e8db) | 4 | 22 | 1.7 | 4 | 0.3 | 1 |
| [toml ab695e6](https://github.com/toml-rs/toml/commit/ab695e6bab7e16fabb89f9624153b3d83ba361e1) | 5 | 37 | 0 | 1 | 0 | 0 |
| [zoxide c479cc8](https://github.com/ajeetdsouza/zoxide/commit/c479cc829442f9487170c19ef8b8a73c9a781b0c) | 5 | 33 | 5 | 18 | 2.7 | 9 |
| **All ten** | **49** | **276** | **20** | **48** | **16.3** | **33** |

<!-- /bench:mutants -->

A real survivor changes what a user of the program or the library sees. A gap is one missing test, so several survivors can point to the same gap.

## What each one found

Over all runs there were 37 different gaps. Saboteur found 24 of them in its three runs, 16 in an average run. cargo-mutants found 20 in its one run, which gives the same answer every time. Only 7 gaps were found by both.

Examples that only saboteur found:

- zoxide: a database line with the rank `nan` is accepted, and that directory is sorted above all others.
- eza: with two patterns that fit one file, the wrong one wins. A name such as `a.tar.gz` loses the color of `*.gz`.
- ripgrep: `rg -z` does not recognize an xz or zstd file without an extension.
- bat: a background color in colon form is shown as a text color.

Examples that only cargo-mutants found:

- zoxide: a database that cannot be read is treated as missing, and the next save replaces it.
- ripgrep: no test runs `rg --json -v`, and the mutant panics on it. Five of the new character classes, such as `[[:punct:]]`, have no test.
- itertools: `size_hint` of `pad_using` is wrong after `next_back`.

Of the 15 cargo-mutants survivors that are not real, 9 only change the size of a buffer in zoxide.

On itertools and on ripgrep 3860ead, the tests caught all bugs in all three saboteur runs, and cargo-mutants still found a gap. A `PASS` does not show that a change is fully tested.

## How it was measured

- **Changes.** Ten commits with 49 to 155 changed lines, 854 in total, picked by hand from recent history in December 2026. Two others were left out, because their own tests failed on clean code or did not work with `cargo nextest`.
- **Same work.** Both tools tested only the changed lines, one mutant at a time, with `cargo test --workspace`, so the full test suite decides. Both used the same build settings, without debug information.
- **Same start.** Each run began with an empty build folder and downloaded dependencies, on the same machine with 4 cores. Saboteur is the code before the first release, and cargo-mutants is 27.1.0.
- **Bugs from the LLM.** Claude Sonnet answered the normal `check` prompt three times for each change, with up to five bugs in each answer. The answers were recorded and replayed, so the time of the call is not in the table.
- **Wait for the LLM.** In a real run the call happens while the clean code is built and tested, so only the rest of the wait adds time. We ran the second answer of each change again with a wait of 60 seconds. The ten changes took 1005 s in place of 792 s, and cargo-mutants took 1569 s. On zoxide, bat 6822c4b and ripgrep 76b7708 saboteur was then slower than cargo-mutants. We did not measure how long a real call takes.
- **CI.** A run with a committed plan makes no call. On zoxide, toml 85761c4 and ripgrep 109c400 such a run took as long as the one with a recorded answer, within 3 seconds.
- **Judging.** Claude read every survivor and decided whether it is real and which test is missing. It saw only the edit, not which tool made it.

The changes, the recorded answers, all survivors with their judgement and the scripts are in [`scripts/bench/`](../scripts/bench).

## Limits

- Ten changes are not many, and other projects can look different.
- No person has checked the judgements. Each one has its reason in [`results.json`](../scripts/bench/results.json).
- The times are from one run of cargo-mutants and three of saboteur. A difference of a few seconds means nothing.
- cargo-mutants can also test a whole project with all its rules. Saboteur only tests a change.

To run both tools on a change of your own, use [`scripts/compare`](../scripts/compare).

## The study of Java bugs

[A Comprehensive Study on Large Language Models for Mutation Testing](https://arxiv.org/abs/2406.09843) used 851 real bugs. A bug counts as detected when the tests that reveal it also fail on at least one mutant. These numbers are from Table 4 of version 5:

| Mutants from | Bugs detected | Mutants that compile | Duplicates |
| --- | ---: | ---: | ---: |
| PIT, rules | 40.1% | 100% | 0.0% |
| Major, rules | 66.9% | 97% | 0.0% |
| Best LLM, DeepSeek-V3 | 91.1% | 77.6% | 7.5% |
| Weakest LLM, StarChat 16B | 38.5% | 16.4% | 12.8% |

So the choice of the model matters a lot. The tools did not make the same number of mutants: Major made 20,831 and the best LLM 33,596. The study did not test saboteur.

## Other tools

| Tool | Mutants from | Languages | Only changed lines |
| --- | --- | --- | --- |
| saboteur | Any LLM | Any, through config | Yes, and it blocks when a changed file has no rule |
| [cargo-mutants](https://crates.io/crates/cargo-mutants) | Rules | Rust | Yes, with `--in-diff` |
| [mutahunter](https://pypi.org/project/mutahunter) | LLM | Any | Not mentioned on its page |
| [LLMorpheus](https://github.com/neu-se/llmorpheus) | LLM | JavaScript, TypeScript | Not mentioned on its page |
