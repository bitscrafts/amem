# Using amem from a NEW container

**Goal**: a fresh container should be able to talk to amem in one step, with no
tribal knowledge and no copy-pasting a URL from a chat log.

amem is a **host service**, not a container. From any container on the tailnet it
is reached over the network at `http://<host>:7420` — REST at `/v1/*`, MCP at
`/mcp`, **one port, one store**.

---

## 1. The one thing to get right

```
MEMORY_URL=http://10.10.10.217:7420        # or http://lnx:7420, or http://host.containers.internal:7420
```

All three resolve and answer today (verified 2026-09-20):

| Hostname | Resolves to | Works |
|---|---|---|
| `10.10.10.217` | the lnx host directly | ✅ (recommended — no DNS dependency) |
| `lnx` | `127.0.1.1 lnx.home.lan lnx` (per-container `/etc/hosts`) | ✅ |
| `host.containers.internal` | `10.10.10.219` | ✅ |

**Prefer the IP.** `lnx` and `host.containers.internal` come from per-container
name resolution that differs by runtime and network mode; the IP is the same
everywhere and is what the deployed tooling uses.

## 2. The 60-second smoke test

From inside the new container:

```bash
MEMORY_URL=http://10.10.10.217:7420

curl -s -m 8 "$MEMORY_URL/v1/health" | python3 -m json.tool
```

Expect `"service": "amem"`, both mounts, and a `store` block with `data_dir` and
`live_items`. **Check `store.data_dir`** — the whole point of that field is that
"healthy" alone does not tell you which store you reached.

Then prove a real read:

```bash
curl -s "$MEMORY_URL/v1/memory/workspace/search" --get \
  --data-urlencode 'q=container setup' --data-urlencode 'k=3' \
  | python3 -c 'import sys,json;print([r["key"] for r in json.load(sys.stdin)["results"]])'
```

## 3. Wire it into the container's own tooling

### Environment (do this once, in the image or the compose file)

```yaml
environment:
  - AGENT_MEMORY_URL=http://10.10.10.217:7420
  - AGENT_MEMORY_TIMEOUT=30
```

`AGENT_MEMORY_URL` is the name the existing tooling already reads — the pi skill,
the Hermes hooks, and the Claude prompt all default to it, then fall back to the
hardcoded IP. Setting it is what makes a container's config portable across hosts.

### Agent clients

**MCP client** (any runtime) — the server URL is:

```
http://10.10.10.217:7420/mcp
```

Stateless Streamable HTTP, no session, no auth. There is no separate MCP port.

**REST client** — base `http://10.10.10.217:7420`, routes under `/v1/memory/...`.
Full surface in [`USING-AMEM.md`](USING-AMEM.md) §6.

### Python

```python
import json, urllib.request, urllib.parse, os

BASE = os.environ.get("AGENT_MEMORY_URL", "http://10.10.10.217:7420")

def store(key, content, topic="workspace", importance=0.6):
    body = json.dumps({
        "key": key, "content": content, "tags": [], "related_topics": [],
        "scope": {"type": "global"},          # NOTE: an object, not a string
        "importance": importance,
    }).encode()
    req = urllib.request.Request(
        f"{BASE}/v1/memory/{topic}/insights", data=body,
        headers={"Content-Type": "application/json"}, method="POST")
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)

def search(q, topic="workspace", k=5):
    qs = urllib.parse.urlencode({"q": q, "k": k})
    with urllib.request.urlopen(f"{BASE}/v1/memory/{topic}/search?{qs}", timeout=30) as r:
        return json.load(r)["results"]
```

## 4. What a new container must NOT do

- **Do not run the amem binary locally** expecting the shared store. It opens
  whatever `AGENT_MEMORY_DATA_DIR` points at, and since 2026-09-20 that argument
  is **required** with no default — a bare `amem` is refused outright, and a
  relative path is rejected before any store is opened. (Before that, it
  defaulted to `./data` and a local run silently created an **empty** store in
  the working directory that looked perfectly healthy.) Only the host service
  holds the real store.
- **Do not use port 7421.** It no longer exists. Any snippet you find with it is
  pre-2026-09-20.
- **Do not assume `scope` is a string.** It is an object: `{"type":"global"}`;
  a bare `"global"` returns **422**.
- **Do not treat HTTP 500 as "amem is down".** A 500 means the *query* was
  rejected (punctuation is full-text-search syntax). A **real outage is no HTTP
  response at all** — that distinction was learned the hard way and is encoded in
  the Hermes hooks.

## 5. Checklist for a new container

```
[ ] network: can reach 10.10.10.217:7420        (curl /v1/health → 200)
[ ] identity: health store.data_dir is the store you expect
[ ] AGENT_MEMORY_URL exported (not just hardcoded)
[ ] MCP clients point at http://10.10.10.217:7420/mcp  (NOT :7421)
[ ] write one item and read it back, to prove it is not a read-only mirror
```

## 6. Why this is a network hop, not a local process

The store is `redb`, which takes an **exclusive lock** — exactly one process may
open it. So "each container runs its own amem" cannot share knowledge; it would
create N divergent stores, which is precisely the defect Phase 2 removed on the
host. Consumers therefore talk to **one** service over HTTP/MCP.

See [`RETIRED-two-process-topology.md`](RETIRED-two-process-topology.md) for the
full account of why per-process stores were abandoned.
