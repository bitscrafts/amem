# spec-31 R5 — a walk on the real store, recorded 2026-12-15T09:32:46Z

> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

Host: hermes · service: amem at http://192.0.2.10:7420 (systemctl --user, unit amem.service)
Binary: fa54400747548aad (installed 2026-12-15T09:28:35Z)

## 1. the topics the graph holds
```
$ curl -sS "http://192.0.2.10:7420/v1/graph/topics" | head -c 300
{"derived_from":"the first path segment of each entity's item keys","count":170,"topics":[{"topic":"agent-artifact-protocol","entities":45,"items":2},{"topic":"agent-invocation-rules","entities":16,"items":1},{"topic":"agent-memory","entities":219,"items":14},{"topic":"agentic-agile","entities":39,"
```

## 2. one entity, and what it touches
```
$ curl -sS "http://192.0.2.10:7420/v1/graph/node/Gate?depth=1&limit=5"
{"name":"Gate","entity_type":"CONCEPT","description":"A validation concept whose semantics are interpreted differently across two conflicting experimental records, representing what constitutes valid validation evidence. | An overloaded term in Pii: in verify-fix.toml, 'gate' is a node named gate of KIND route; separately, there is a server-registered gate kind that serves as a human-approval gate. | The gate mechanism in pidag's scheduler that supports the exact string pattern '<node>:fail'.","item_degree":3,"relation_degree":7,"items":["amem-hold/f93205f2f3755abc","insights/pii-failover-is-graph-native","pidag/research/lineage-feature-comparison-matrix-2026-08-30"],"depth":1,"neighbours":[{"other":"pidag","direction":"in","description":"Pidag contains the gate mechanism in its scheduler.","strength":1.0,"items":["pidag/research/lineage-feature-comparison-matrix-2026-08-30"]},{"other":"src/scheduler/execute.rs","direction":"in","description":"The file contains the implementation of pidag's gate.","strength":1.0,"items":["pidag/research/lineage-feature-comparison-matrix-2026-08-30"]},{"other":"20260812-bloodtest-green-on-fixed-code","direction":"in","description":"Experimental record A describes modular split mechanics and isolated failure-branch evidence related to the gate validation semantics.","strength":0.85,"items":["amem-hold/f93205f2f3755abc"]},{"other":"20260812-first-real-end-to-end-software-generation","direction":"in","description":"Experimental record B documents successful validation runs that formally capture the gate's semantics in a complete end-to-end pipeline.","strength":0.85,"items":["amem-hold/f93205f2f3755abc"]},{"other":"l1 if_true/if_false","direction":"out","description":"Pidag's gate is a deliberate minimal subset of demo-repo's L1 checks.","strength":0.8,"items":["pidag/research/lineage-feature-comparison-matrix-2026-08-30"]}],"truncated":true}
```

## 3. an entity that does not exist must be 404, not an empty 200
```
$ curl -o /dev/null -w "%{http_code}\n" ".../v1/graph/node/nonexistent-entity-xyz"  -> 404
```
## 4. one hop out: the entity "pidag" and one of its neighbours
```
$ curl -sS ".../v1/graph/node/pidag?depth=1&limit=3"
name: PIDAG | relation_degree: 495
  -> /projects/pidag/docs/ci-guards-and-xtask-migration.md (in) The document is part of the pidag project's docs directory, 
  -> /projects/pidag/docs/graphify-integration.md (in) The document is part of the pidag project's docs directory, 
  -> 03-multi-project-workspace (in) 03-multi-project-workspace is a specification for the pidag 
```

## 5. a path between two entities, and what "no path" looks like
```
$ curl -sS ".../v1/graph/path?from=Gate&to=03-multi-project-workspace&max_hops=3"
{"from":"Gate","to":"03-multi-project-workspace","found":true,"hops":2,"nodes":["gate","pidag","03-multi-project-workspace"],"truncated":false}
$ curl -sS ".../v1/graph/path?from=Gate&to=television&max_hops=1"   # expect found:false, not an error
{"from":"Gate","to":"television","found":false,"hops":0,"nodes":[],"truncated":false}
```

## 6. the hop from an entity to one of ITS ITEMS, and the item text

The item key the graph reports is the FULL key (`pidag/research/…`), so the route wants it whole after `/items/` —
`.../v1/memory/<topic>/items/<the key as reported>`; a truncated key answers 404 with the key it looked for.

```
$ curl -sS ".../v1/memory/pidag/items/pidag/research/lineage-feature-comparison-matrix-2026-08-30" | head -c 300
{"key":"pidag/research/lineage-feature-comparison-matrix-2026-08-30","content":"CROSS-VALIDATION RESULT of the demo-repo->pidag->pi-orchestration lineage (2026-08-30): which cut features are genuinely worth re-adding cheaply at the pidag layer, ...
```


## 7. the same walk with the deployed binary (`amem graph …`)

`amem graph` takes a write handle on a redb store, and redb admits one writer, so against the LIVE directory while
the service is running it refuses (correctly, exit 2):

```
$ ~/.local/bin/amem graph topics --data-dir ~/.local/share/amem/data/rest
FATAL: cannot open the store at "~/.local/share/amem/data/rest":
storage (redb) database error: Database already open. Cannot acquire lock.
$ echo $?
2
```

On a COPY of the store the same verbs answer (this is OPS-011 in the queue; the fix is a read-only open or a
`--base-url` mode):

```
$ S=/tmp/amem-walk-copy; mkdir -p $S
$ cp ~/.local/share/amem/data/rest/agent-memory.redb $S/agent-memory.redb
$ ~/.local/bin/amem graph topics --data-dir $S | head -3
# derived from the first path segment of each entity's item keys
agent-artifact-protocol	45	2
agent-invocation-rules	16	1
$ ~/.local/bin/amem graph node Gate --depth 1 --limit 2 --data-dir $S | head -6
name	Gate
type	CONCEPT
description	A validation concept whose semantics are interpreted differently across two conflicting experimental records, ...
item_degree	3
relation_degree	7
item	amem-hold/f93205f2f3755abc
```

Output is tab-separated `key<TAB>value`, one fact per line, and the exit codes are part of the contract
(`0` answered, `2` bad usage/store, `3` no path) — so a script branches without parsing prose.
