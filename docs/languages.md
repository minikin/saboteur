# Add a language

Write a `[[target]]`. That is all a language needs: Python, Go and shell have no code of their own in saboteur. Two things make the result better:

- `normalize` lets saboteur drop mutants and changes that only touch comments or spacing. Without it and without `language`, every changed line counts, also a blank line or a trailing space, because it can be part of a string. A mutant that only moves blank lines or trailing spaces is still dropped.
- `evidence` decides what a kill is. `exit-code` fits any runner whose exit code separates failed tests from other errors. When the runner can write a JUnit XML file, pass `{report}` as its path, and saboteur names the failed tests, as in [`examples/python.toml`](../examples/python.toml). The exit code alone still decides. With pytest, add `"--no-cov"` to the test command when the project sets a coverage limit, such as `--cov-fail-under` or `fail_under`. A missed limit exits with 1 like a failed test, and would count as a caught bug. `jest-json` reads the report of Jest and Vitest and also names the failed tests. A test file that breaks before its first test is no kill, the mutant counts as `check_failed`. If your runner uses the same code for both, wrap it in a small script that tells them apart.

Known limit of `language = "rust"`: a change that only touches doc comments counts as no runtime change. Macros such as clap's derive can turn doc comments into program output, and such a change is not tested.

`cargo nextest` runs every test in its own process. Tests that share a folder can then disturb each other and fail at random, which looks like a kill. Run the clean tests several times first, and use `cargo test` when they are only reliable there.
