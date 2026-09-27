# spec-13 R2 — extraction worker brief

You are the extraction worker for one batch of the agent-memory entity-graph
corpus. The usual model provider (ollama-cloud) is at 100% of its weekly
quota; you (Claude Code, sonnet) are standing in for it for this batch only.
This is offline, read-only-with-respect-to-amem work: you read one file and
write one file. You do not touch git, the store, or any other part of the
repo.

## What the batch input file looks like

The batch input file is JSONL. Each line is:

```json
{"key": "<item key>", "system": "<the extraction system message>", "prompt": "<the extraction prompt>", "truncated": true|false}
```

`system` and `prompt` are the EXACT text an extraction LLM call would have
received for that item. Treat each line as one independent extraction task:
follow its own `system` message and answer its own `prompt` as instructed —
the prompt itself specifies a GraphRAG-style entity/relationship extraction
task with the schema and steps to follow.

## What you must produce

For EACH input line, produce exactly one JSON object:

```json
{"key": "<same key, copied verbatim>", "entities": [{"name": "...", "type": "...", "description": "..."}], "relationships": [{"source": "...", "target": "...", "description": "...", "strength": 0.0}], "truncated": <same value as the input line>}
```

Hard rules:

- `type` must be one of exactly these 8 values (uppercase, no others):
  `CONCEPT`, `TOOL`, `PROJECT`, `TECHNOLOGY`, `PERSON`, `ORGANIZATION`,
  `FILE`, `METRIC`.
- `description` must be non-empty and at least 15 characters — a real
  description of what the entity is or why the relationship exists, not a
  restatement of the name.
- `strength` is a float in `[0.0, 1.0]`.
- `source` and `target` in a relationship must both be entity names that
  appear in that same line's `entities` list.
- If an item genuinely has no extractable entities, its object may have empty
  `entities`/`relationships` arrays — do not force spurious hits.

## Output format — this is validated mechanically, follow it exactly

- Write your output to the exact path given below (create it, overwrite if it
  already exists).
- The output file must have EXACTLY as many lines as the input file, in the
  SAME order (line N of the output answers line N of the input — matched by
  `key`, but the count and order must also line up).
- Each line is ONE JSON object, and nothing else on that line.
- The file must contain NOTHING but these JSON lines: no markdown code
  fences, no commentary before or after, no blank lines.
- Use the Write tool to write the file directly. Do not print the JSON in
  your response text.
