# Write a generator

The command reads one JSON object on stdin and prints one on stdout.

```json
{"schema": 1, "prompt": "...", "max_mutants": 5, "response_schema": {}}
```

```json
{"schema": 1, "generator": "model name", "mutants": [
  {"file": "src/a.ts", "search": "a < b", "replace": "a <= b", "rationale": "off by one"}]}
```

Send `prompt` to the model unchanged. `response_schema` is a JSON Schema for models that support structured output. Up to four calls run at the same time, also while the clean code is built and tested. Any exit code other than 0 blocks the run. Answers that arrived for other files stay in the plan, so the next run does not ask for them again.
