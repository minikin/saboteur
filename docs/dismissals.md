# Mutants that change nothing

Some mutants behave the same as the original, so no test can kill them. Have someone other than the author review the survivor, then pass the decision with `--dismissals`:

```json
{"schema": 1, "dismissals": {"<mutant id or diff_id from the report>": {"reason": "...", "by": "..."}}}
```

An id is tied to the exact file content, so a dismissal ends when the file changes. The survivor is then tested again. A dismissed mutant is never counted as a kill, and a `PASS` prints how many were dismissed. Dismiss `diff_id` when the whole diff has nothing to test, for example when it only deletes code and the failure stage is `nothing_to_mutate`.
