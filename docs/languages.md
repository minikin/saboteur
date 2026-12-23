# Add a language

Write a `[[target]]`. That is all a language needs: Python, Go and shell have no code of their own in saboteur. Two things make the result better:

- `normalize` lets saboteur drop mutants and changes that only touch comments or spacing. Without it and without `language`, every changed line counts, also a blank line or a trailing space, because it can be part of a string. A mutant that only moves blank lines or trailing spaces is still dropped.
- `evidence` decides what a kill is. `exit-code` fits any runner whose exit code separates failed tests from other errors. `jest-json` reads the report of Jest and Vitest and also names the failed tests. A test file that breaks before its first test is no kill, the mutant counts as `check_failed`. If your runner uses the same code for both, wrap it in a small script that tells them apart.

Known limit of `language = "rust"`: a change that only touches doc comments counts as no runtime change. Macros such as clap's derive can turn doc comments into program output, and such a change is not tested.
