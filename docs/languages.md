# Add a language

Write a `[[target]]`. That is all a language needs: Python, Go and shell have no code of their own in saboteur. Two things make the result better:

- `normalize` lets saboteur drop mutants and changes that only touch comments or spacing. Without it, only blank lines and trailing spaces are ignored.
- `evidence` decides what a kill is. `exit-code` fits any runner whose exit code separates failed tests from other errors. `jest-json` reads the report of Jest and Vitest and also names the failed tests. If your runner uses the same code for both, wrap it in a small script that tells them apart.
