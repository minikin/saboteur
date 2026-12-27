# Write a generator

The command reads one JSON object on stdin and prints one on stdout.

```json
{"schema": 1, "prompt": "...", "max_mutants": 5, "response_schema": {}}
```

```json
{"schema": 1, "generator": "model name", "mutants": [
  {"file": "src/a.ts", "search": "a < b", "replace": "a <= b", "rationale": "off by one"}]}
```

Send `prompt` to the model unchanged. `response_schema` is a strict JSON Schema for models that support structured output. Up to four calls run at the same time, also while the clean code is built and tested. Any exit code other than 0 blocks the run. Answers that arrived for other files stay in the plan, so the next run does not ask for them again.

## Example: OpenAI-compatible HTTP API

[`examples/saboteur-claude`](../examples/saboteur-claude) calls the Claude Code CLI. Any OpenAI-compatible Chat Completions API (OpenAI, OpenRouter, vLLM, llama.cpp) takes 10 lines of shell with `curl` and `jq`:

```sh
#!/bin/sh
set -eu
body=$(jq --arg model "${SABOTEUR_MODEL:-gpt-5.4}" '{
  model: $model,
  messages: [{role: "user", content: .prompt}],
  response_format: {type: "json_schema", json_schema: {name: "mutants", strict: true, schema: .response_schema}}
}')
curl -fsS "${OPENAI_BASE_URL:-https://api.openai.com/v1}/chat/completions" \
  -H "Authorization: Bearer $OPENAI_API_KEY" -H "Content-Type: application/json" -d "$body" |
  jq -re '.choices[0].message.content'
```

Save it outside the repository on your `PATH`, make it executable with `chmod +x`, and add `"OPENAI_API_KEY"` (plus `"OPENAI_BASE_URL"` and `"SABOTEUR_MODEL"` if you use them) to `generator.pass_env` in `saboteur.toml`.
