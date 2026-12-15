<!-- REGRA-DO-OPERADOR: nao remover; ver /projects/AGENTS.md -->
## HARD RULE — o agente não age pelo operador (ordem expressa, 2026-11-27)

Palavras do operador: **«nao pode agir por mim!!! nem utilizar de contas sem o meu pedido explicito»**.

- **Nunca agir em nome do operador.** Decisões, compromissos, palavras dirigidas a terceiros e
  entregas são dele. O agente prepara, mostra o rascunho e espera.
- **Nunca usar as contas dele sem pedido explícito na mesma conversa**: email (Gmail/Composio),
  Drive, Classroom, SIGAA, GitHub, calendário, cloud, hardware com credenciais. Um pedido
  explícito vale para *aquela* acção, não para a seguinte.
- **Ler não é escrever.** Consultar (dentro das regras de cada serviço) e verificar não autoriza
  publicar, enviar, apagar, comentar, abrir PR nem fazer commit de nada.
- **Pedido ambíguo resolve-se para o lado seguro.** «Envia para o professor» lê-se: preparar o
  email num ficheiro e devolver o caminho ao operador para ele enviar. «Responde» o mesmo.
- **Quando há dúvida, a resposta é uma pergunta** — nunca uma acção irreversível na conta dele.

## graphify

This project has a knowledge graph at graphify-out/ with god nodes, community structure, and cross-file relationships.

When the user types `/graphify`, use the installed graphify skill or instructions before doing anything else.

Rules:
- For codebase questions, first run `graphify query "<question>"` when graphify-out/graph.json exists. Use `graphify path "<A>" "<B>"` for relationships and `graphify explain "<concept>"` for focused concepts. These return a scoped subgraph, usually much smaller than GRAPH_REPORT.md or raw grep output.
- Dirty graphify-out/ files are expected after hooks or incremental updates; dirty graph files are not a reason to skip graphify. Only skip graphify if the task is about stale or incorrect graph output, or the user explicitly says not to use it.
- If graphify-out/wiki/index.md exists, use it for broad navigation instead of raw source browsing.
- Read graphify-out/GRAPH_REPORT.md only for broad architecture review or when query/path/explain do not surface enough context.
- After modifying code, run `graphify update .` to keep the graph current (AST-only, no API cost).

## The gate — `cargo xtask gate` (2026-12-13)

A commit in this repo is refused unless the exact tree being committed has been through the gate
(`/root/.config/git/hooks/pre-commit` compares `git write-tree` against `_tmp/autonomy/gate-pass.txt`).

```
cargo xtask gate                       # usage-check · lint · fmt · features · test · canary
git add <the paths you are committing>
bash ~/.config/git/hooks/gate-pass.sh  # writes the tree hash the hook checks
git commit
```

What each part catches, and why it exists:

| task | catches | the failure it was written for |
|---|---|---|
| `lint` | clippy findings, counted from `--message-format=json` (never from text shape) | a counter that matched nothing reported `findings=0` while a warning was present |
| `fmt` | `rustfmt --check` | a commit landing on an unformatted tree |
| **`features`** | `entity-graph` missing from `default`, or a built binary without the route string | **40 days**: the unit set `AGENT_MEMORY_ENTITY_GRAPH=true`, `/health` echoed it, the binary had no graph, 4 667 hook firings carried `graph_chars=0` |
| `test` | the workspace tests | regressions that the audit cannot see |
| **`canary`** | the LIVE service: a 404 from `graph-context`, or a 200 with zero entities | a health check that treats "no graph" as healthy |

Two rules that make the gate worth having:

- **A gate is only real once falsified.** `cargo xtask falsify` plants the defect each gate claims to catch, asserts
  the gate refuses **naming the planted file** (a pre-existing finding elsewhere must not be mistaken for proof), then
  restores the file byte for byte and asserts it is clean again.
- **`features` fails when no binary is found** — it does not skip. A check that passes because it could not look is
  the defect it exists to catch.
- **After editing `xtask/`, run it.** A task that no longer compiles is a gate outage, and the error appears inside
  `xtask` — which reads like the repo is broken rather than the tool. This happened here: a variable renamed in
  `falsify` left `cargo xtask lint` failing with `E0425` for an hour, because the last successful run predated the edit.

Formatting an individual file by hand needs the workspace edition, or the imports get sorted by the wrong rules and
`fmt --check` stays red after you "fixed" it: `rustfmt --edition 2024 <file>` (this workspace is on 2024).

`cargo xtask ci` remains the repo-side aggregate (usage-check, lint, fmt, dead-code, test) and needs no running
service. `gate` adds the two checks that look at the deployed artefact and the live service.
