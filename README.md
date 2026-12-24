# saboteur

Saboteur breaks the code you just changed and checks that your tests notice.

It reads a git diff, asks an LLM for small realistic bugs in the changed lines, and runs your tests against each one. If the tests still pass, the bug survived and the run fails. It works with any language, any test runner and any LLM: those are commands in one config file, not code in this tool.

## Give this to your coding agent

Open your agent in your project, replace the task line and paste this:

```text
Read all of https://raw.githubusercontent.com/minikin/saboteur/main/docs/agent-guide.md and follow it in this project.
If saboteur is already installed, `saboteur guide` prints the same guide offline.

My task: <for example: check that my tests would catch bugs in my last commit>

Before the first run that calls an LLM, show me the config, which code goes to which LLM, and where the tests will run. Then wait for my yes.
```

You still have to say yes to that run, and to any mutant the agent wants to dismiss. To set it up yourself, read [Install](#install) and [Use](#use).

## Why not classic mutation testing

Classic tools change code by fixed rules: `<` becomes `<=`, `+` becomes `-`, a function returns a default. That gives many mutants, and few of them look like a bug a person would write. An LLM reads the code and writes a few that do.

In [a study of 851 real Java bugs](https://arxiv.org/abs/2406.09843), LLM mutants matched 76.47% of the bugs and rule-based mutants 44.15%. A bug counts as matched when the tests that reveal it also fail on at least one mutant. The price is more broken mutants: 32.73 points more did not compile and 3.64 points more changed nothing. That is why saboteur checks every mutant before it counts.

Here are both kinds on two changes, each on the same 4-core machine with a cold build. The first is [a refactoring of `fd`](https://github.com/sharkdp/fd/commit/238156248) with 195 changed lines. The second is 183 lines of saboteur itself.

| Change | Tool | Mutants | Survivors | Real gaps | Time |
| --- | --- | --- | --- | --- | --- |
| fd | saboteur | 10 | 1 | 1 | 85 s, plus about 25 s for the LLM |
| | cargo-mutants 27.1.0, changed lines | 43 | 2 | 0 | 112 to 137 s |
| | cargo-mutants, whole changed files | 224 | 52 | not judged | 509 s |
| saboteur | saboteur | 6 | 2 | 2 | 58 s, plus 7 s for the LLM |
| | cargo-mutants, changed lines, 2 jobs | 62 | 3 | 1, which saboteur found too | 147 s |

In fd the LLM made a check look at the first pattern only, and no test noticed. The two rule-based survivors skip a fast path and give the same result as before by our reading, so no test can kill them.

These are two runs and not a benchmark. They were made before saboteur ran the tests twice for each kill, so expect somewhat more time now. On a small change most of the time is the build, and the tools are about equal: 52 changed lines of fd took saboteur 71 s without the LLM and cargo-mutants 68 s, and both found nothing. Mutants from an LLM also differ from run to run. The gain is fewer mutants to read and bugs that no operator swap makes. `scripts/compare` in this repository runs both tools on a change of yours.

### Where the idea comes from

Saboteur follows ACH, the system in Meta's paper [Mutation-Guided LLM-based Test Generation at Meta](https://arxiv.org/abs/2501.12862): a few specific mutants from an LLM in place of many generic ones. Meta ran it on 10,795 Kotlin classes, and engineers in its trials accepted 73% of the tests it led to. ACH also writes the tests. Saboteur does not. It gives a verdict on yours, for any language and with any LLM. Mutating only the lines of a change is how [Google](https://arxiv.org/abs/2102.11378) made mutation testing practical in code review.

### Other tools

| Tool | Mutants from | Languages | Only changed lines |
| --- | --- | --- | --- |
| saboteur | Any LLM | Any, through config | Yes, and it blocks when a changed file has no rule |
| [cargo-mutants](https://crates.io/crates/cargo-mutants) | Rules | Rust | Yes, with `--in-diff` |
| [mutahunter](https://pypi.org/project/mutahunter) | LLM | Any | Not mentioned on its page |
| [LLMorpheus](https://github.com/neu-se/llmorpheus) | LLM | JavaScript, TypeScript | Not mentioned on its page |

Use a rule-based tool when you want every operator covered, no LLM and no cost for each run. The two find different gaps and work well together.

### It tests itself

A run over all 3,000 lines of saboteur's own code made 35 mutants. The tests killed 12 and missed 23, although 48 tests passed and no function had a CRAP score above 15. After 12 more tests the same 35 mutants are all killed. Every pull request that changes the code now has to pass saboteur, see [Contributing](CONTRIBUTING.md#saboteur-tests-itself).

## Install

Not released yet. These commands work from the first release on.

```sh
cargo binstall saboteur          # ready binary, nothing is compiled
cargo install saboteur --locked  # from source, Rust 1.89 or newer
```

You do not need Rust. This does the same without Cargo, here for Linux on x86_64:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/minikin/saboteur/releases/latest/download/saboteur-x86_64-unknown-linux-musl.tar.gz | sudo tar xzo -C /usr/local/bin saboteur
```

The other archives end in `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` and `x86_64-apple-darwin`. Saboteur itself needs only `git` at run time. Your config names the other programs: the build and test tools of your project, and the command that calls your LLM.

## Use

1. Copy the closest config from [`examples/`](examples) to `saboteur.toml` in your repository and commit it. `saboteur guide` prints the ones for Python and Rust. The Rust one needs [`cargo-nextest`](https://nexte.st).
2. Install a generator, the command that calls your LLM. [`examples/saboteur-claude`](examples/saboteur-claude) is one in a few lines of shell. It needs `claude`, signed in, and `jq`. Copy it to a folder on your `PATH`, outside the repository, and run `chmod +x` on it.
3. Check the setup. This builds and tests the clean code and never calls the LLM. Keep the report and the plan outside the repository, because a committed copy blocks the next run:

   ```sh
   work=/tmp/saboteur-$(basename "$PWD")
   saboteur baseline --config saboteur.toml --out "$work/report.json"
   ```

   Leave out `--config`, here and below, once the base commit has `saboteur.toml`.

4. Test the change:

   ```sh
   saboteur check --config saboteur.toml --plan "$work/plan.json" --out "$work/report.json"
   ```

5. Optional: ask what your tests miss. The LLM sees the tests this time, and the answer never fails a change. See [Find gaps in your tests](docs/advise.md):

   ```sh
   saboteur advise --config saboteur.toml --plan "$work/advice-plan.json" --out "$work/advice.json"
   ```

A run tests the commits between the main branch and `HEAD`, and the first line of its progress on stderr names both ends. The main branch is `origin/HEAD`, or else `main` or `master`. Pass `--base` and `--head` for other commits, for example `--base HEAD~1` when you work on main itself. A name that can mean two different commits, such as a tag and a branch with the same name, is refused, so pass `refs/heads/<name>` or the full hash then. Forms such as `@{-1}` or `@{u}` are refused as well. Use a branch, a tag, a hash or `HEAD`, if needed with `~` or `^` and a number after it. Without `--config` the config is read from the base commit, so a change cannot loosen its own rules. Only commits are tested, and uncommitted files give a warning.

This is what a survivor looks like. The change makes orders below 50 free, and no test uses exactly 50:

```text
SURVIVORS: 1 mutant(s) survived, 0 had no test

fee.sh:1: survived
  50 itself becomes free
  - -lt 50
  + -le 50

Next: write a test that fails on each of these bugs, commit it, and run the same command again with the same --plan and with --base <hash>
Report: /tmp/demo/report.json
```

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

## What you can rely on

- The clean code must build and pass before the first mutant is tested. The LLM works in the meantime. When the clean code fails, the calls are stopped, and it costs you at most four: the others wait until the clean tests pass. `saboteur baseline` finds broken code without any call.
- Each different test command runs on it once before the first mutant that needs it, so a command without `{file}` runs once.
- The clean code must build and pass again after the last kill, so tests that break during the run and stay broken end in `BLOCKED` and not in `PASS`. `check` skips this last run when a mutant survived, because the run fails anyway. `advise` always does it. `kills_confirmed` in the report says whether it happened.
- A kill in `check` needs two failures of the same test command. When the command passes the second time, its failure does not count and the report has `flaky: true` for this mutant. The mutant then counts as survived, unless a later command in `test` catches it. A `check` command that rejects a mutant runs twice as well, and a test command that crashes gets a second try. Second runs are skipped once a mutant has survived, and in `advise`. This lowers the risk from flaky tests and does not remove it.
- The private clone goes back to its state after `setup` before every `check` and `test` command. Files that git tracks are restored and new files are deleted. Files that `.gitignore` names and new files from `setup` stay, so build caches survive. A test that writes an ignored snapshot or cache can still cause a wrong kill.
- A change that only deletes code or only changes a file mode leaves no line to mutate. It is `BLOCKED` until a reviewer [dismisses](docs/dismissals.md) it. Beside other changes, the first line of the output names such files.
- A test command that fails on any edited file, such as `git diff --exit-code` or a format check, makes mutants look caught.
- Every changed file must match a target or an `ignore` rule. A forgotten folder blocks the run.
- Only outcomes listed in the config count. A mutant with an unknown exit code has no clear result. The clean code is tested again, the run goes on with the other mutants, and it ends in `BLOCKED`, or in `SURVIVORS` when one survived.
- `next` in the report has the next step, the ids of the open mutants, and the command to run again.
- Mutants are saved in the plan file. A retry replays them without a new LLM call, and a survivor stays until a test kills it. When one LLM call fails, the answers for other files stay in the plan.
- `--out` refuses an existing file that is not a saboteur report.
- A `PASS` also prints how many mutants a reviewer dismissed, and the changed files without a killed mutant.
- In `check`, the LLM sees only the changed code around the diff. It runs in an empty folder and never sees the tests, except for tests inside a source file when the language has no built-in support.
- `advise` shows the tests on purpose, and its mutants never count in a `check`.
- Your repository is not changed. The work happens in a private clone in the cache folder.

## Safety

Saboteur runs your build and your tests on code that an LLM changed. A mutant can delete the wrong folder or call the wrong service. Run it where your tests may do anything: a container or a throwaway machine, without production credentials.

Saboteur runs on Linux and macOS. Windows is not supported.

## Documentation

- [Guide for coding agents](docs/agent-guide.md): the whole way from install to verdict, also printed by `saboteur guide`
- [Configuration](docs/config.md): every key of `saboteur.toml`, with defaults
- [Find gaps in your tests](docs/advise.md): `saboteur advise`, where the LLM sees the tests
- [Performance](docs/performance.md): what takes time, and when `--jobs` helps
- [Add a language](docs/languages.md)
- [Write a generator](docs/generators.md): the JSON your LLM command reads and prints
- [Run in CI without an LLM](docs/ci.md): commit the mutants, and CI needs no key
- [Mutants that change nothing](docs/dismissals.md): what to do with a survivor no test can kill

## License

MIT. See the [LICENSE](LICENSE) file.
