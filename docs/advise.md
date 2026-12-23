# Find gaps in your tests

`saboteur advise` shows the LLM your tests and asks for bugs that they miss. Then it proves each one: it puts the bug in and runs the tests. What survives is a gap.

| | `saboteur check` | `saboteur advise` |
| --- | --- | --- |
| Question | Do the tests catch ordinary bugs? | What do the tests miss? |
| The LLM sees the tests | Never | Yes |
| Fails a change | Yes | Never |
| Where to run it | On every pull request | On your machine, before you open one |

No test suite catches everything, so an LLM that sees the tests can nearly always find one more gap. That makes `advise` a good source of ideas and a bad gate.

## Use

1. Name the test files in `saboteur.toml`. Paths are relative to the `root` of the target:

   ```toml
   [[target]]
   tests = ["tests/**/*.rs"]
   ```

   With `language = "rust"` the test code inside a changed file is shown too. A crate that has only such tests uses `tests = []`.

2. Commit your change and run:

   ```sh
   work=/tmp/saboteur-$(basename "$PWD")
   saboteur advise --base main --head HEAD --config saboteur.toml --plan "$work/advice-plan.json" --out "$work/advice.json"
   ```

   Leave out `--config` once the base commit has `saboteur.toml`. Keep both files outside the repository, because a committed copy blocks the next run.

3. Read the gaps. Each one names the line, says what goes wrong, and shows the edit that no test noticed:

   ```text
   GAPS: the tests missed 1 of 5 mutant(s)

   src/limit.rs:12: survived
     A request exactly at the limit is accepted.
     - if used < limit {
     + if used <= limit {

   Next: add tests for the gaps that matter
   Report: /tmp/saboteur-shop/advice.json
   ```

4. Add a test for each gap that matters, commit, and run the same command again. It replays the same bugs without an LLM call, so you see which gaps are closed.

Delete the plan file to get new ideas.

## Verdicts

| Exit | Verdict | Meaning |
| --- | --- | --- |
| 0 | `GAPS` | The tests missed at least one bug |
| 0 | `NO_GAPS_FOUND` | The tests caught all bugs of this run. It does not prove that they are complete |
| 0 | `NOT_APPLICABLE` | No production code changed what runs |
| 2 | | Bad arguments, config or plan file, or base and head are the same commit. There is no report |
| 4 | `BLOCKED` | The run proves nothing. `failure` in the report says why |

Not every gap needs a test. Some bugs do not matter to anyone, and some edits change nothing a user can see.

A mutant counts as caught after one failed test run, while `check` needs two. So a flaky test can hide a gap here. The clean tests always run once more after the last caught mutant, and a failure there is `BLOCKED`.

## What the LLM gets

The changed code, as in `check`, and up to `limits.test_bytes` of test code. When the tests do not fit, the parts that share the rarest words with the changed code go first. `tests` in the report lists what was shown, shown in part, or left out.

Test code often holds sample data. Make sure it may be sent to your LLM.

## Why it has its own plan file

Bugs written with the tests in view must not decide about a merge. `check` refuses a plan file from `advise`, and `advise` refuses one from `check`.
