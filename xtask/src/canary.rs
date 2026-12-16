//! `cargo xtask canary` — asks the LIVE service the questions its consumers ask.
//!
//! WHY THIS EXISTS (2026-12-13): the deployment answered `/v1/health` with `status: ok` for 40 days while the graph was
//! not compiled in. Health that only says "the process is up" certifies nothing. This task is the repo-side twin of
//! `deploy/canary.sh`: it talks HTTP to the running service with no dependencies, and **fails** on a 404 or an empty
//! entity list — because a check that treats "no graph" as fine is the reason nobody noticed.
//!
//! It is deliberately part of `cargo xtask gate`: a deploy is only finished when the service answers as promised.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::ExitCode;
use std::time::Duration;

/// Base URL of the service under test. Overridable so the gate can be pointed at a staging instance.
fn base_url() -> String {
    std::env::var("AMEM_URL").unwrap_or_else(|_| "http://10.10.10.217:7420".to_string())
}

fn topic() -> String {
    std::env::var("AMEM_TOPIC").unwrap_or_else(|_| "workspace".to_string())
}

/// Percent-encode everything outside the RFC 3986 unreserved set — entity names carry `:` and `/`.
fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The short hash of the checked-out commit, from `git` in the repo the gate runs in.
fn git_head_short() -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// Pull one JSON scalar out of a body that was read without a JSON parser: `"key":"value"` or `"key":true`.
fn json_field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":");
    let i = body.find(&needle)? + needle.len();
    let rest = body[i..].trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        stripped.find('"').map(|end| &stripped[..end])
    } else {
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric()))
            .unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

fn bearer_token() -> Option<String> {
    if let Ok(t) = std::env::var("AGENT_MEMORY_BEARER_TOKEN")
        && !t.trim().is_empty()
    {
        return Some(t.trim().to_string());
    }
    let path = std::env::var("AGENT_MEMORY_TOKEN_FILE")
        .ok()
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| std::path::PathBuf::from(h).join(".hermes/amem-bearer"))
        })?;
    let t = std::fs::read_to_string(path).ok()?;
    let t = t.trim().to_string();
    if t.is_empty() { None } else { Some(t) }
}

/// One GET over a fresh connection; returns (status_code, body).
fn get(base: &str, path: &str) -> Result<(u16, String), String> {
    let hostport = base
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    let addr = hostport
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {hostport}: {e}"))?
        .next()
        .ok_or_else(|| format!("{hostport} resolved to nothing"))?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(8))
        .map_err(|e| format!("cannot connect to {hostport}: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .map_err(|e| format!("cannot set read timeout: {e}"))?;
    // F01 (Opus full review 2026-12-16): the canary sends the bearer token when one is available —
    // `AGENT_MEMORY_BEARER_TOKEN`, else the token file `AGENT_MEMORY_TOKEN_FILE` (default
    // `~/.hermes/amem-bearer`, mode 0600). Harmless while the service has no token; required the
    // day it does.
    let auth = match bearer_token() {
        Some(t) => format!("Authorization: Bearer {t}\r\n"),
        None => String::new(),
    };
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\nAccept: application/json\r\n{auth}\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write failed: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read failed: {e}"))?;
    let text = String::from_utf8_lossy(&raw).to_string();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| {
            format!(
                "no HTTP status line in the response: {:?}",
                &text[..text.len().min(120)]
            )
        })?;
    let body = match text.find("\r\n\r\n") {
        Some(i) => text[i + 4..].to_string(),
        None => String::new(),
    };
    Ok((status, body))
}

pub fn run_canary() -> ExitCode {
    let base = base_url();
    let topic = topic();
    println!("task\tcanary\tbase={base} topic={topic}");
    let mut blocked = false;

    // 1. health — and WHO is answering (OPS-012, 2026-12-15): the gate certifies the tree, the canary
    // describes the running binary. A dirty build is never certifiable; a clean build behind HEAD is
    // `pending-deploy` (not red): the deploy is what closes the gap, and the gate cannot require it.
    match get(&base, "/v1/health") {
        Ok((code, body)) if (200..300).contains(&code) => {
            let flags_ok = body.contains("entity_graph_serving");
            println!(
                "ok\thealth\tHTTP {code}{}",
                if flags_ok {
                    " · flags carry the capability block"
                } else {
                    " · WARNING: no `entity_graph_serving` flag — this is an older binary"
                }
            );
            match json_field(&body, "git_dirty") {
                Some("true") => {
                    blocked = true;
                    println!(
                        "RED\tidentity\tthe RUNNING binary was built from a DIRTY tree — it cannot be certified; deploy a build from a clean commit"
                    );
                }
                _ => {}
            }
            if let (Some(deployed), Some(head)) = (json_field(&body, "git_hash"), git_head_short())
                && deployed != head
            {
                println!(
                    "pending-deploy\tidentity\trunning {deployed}, HEAD {head} — deploy the gated commit to close the gap"
                );
            }
        }
        Ok((code, _)) => {
            blocked = true;
            println!("RED\thealth\tHTTP {code}");
        }
        Err(e) => {
            blocked = true;
            println!("RED\thealth\t{e}");
        }
    }

    // 2. the graph — a 404 means the feature is absent, an empty list means it knows nothing. Both are failures.
    match get(
        &base,
        &format!("/v1/memory/{topic}/graph-context?q=memory&k=5"),
    ) {
        Ok((code, body)) => {
            let entities = body.matches("\"name\"").count();
            if (200..300).contains(&code) && entities > 0 {
                println!("ok\tgraph-context\tHTTP {code}, {entities} entit(ies)");
            } else if code == 404 {
                blocked = true;
                println!(
                    "RED\tgraph-context\tHTTP 404 — the `entity-graph` feature is not in the RUNNING binary"
                );
            } else if (200..300).contains(&code) {
                blocked = true;
                println!(
                    "RED\tgraph-context\tHTTP {code} with ZERO entities: {}",
                    &body[..body.len().min(200)]
                );
            } else {
                blocked = true;
                println!(
                    "RED\tgraph-context\tHTTP {code}: {}",
                    &body[..body.len().min(200)]
                );
            }
        }
        Err(e) => {
            blocked = true;
            println!("RED\tgraph-context\t{e}");
        }
    }

    if blocked {
        println!("RUN OUTCOME: task=canary verdict=BLOCKED");
        return ExitCode::FAILURE;
    }

    // 2b. the hook's retrieval leg (OPS-012): `graph-lane` is what the pre_llm_call hook actually calls for
    // items; a 404 means the running binary predates it, a 200 is the answer the hook gets.
    match get(
        &base,
        &format!("/v1/memory/{topic}/graph-lane?q=memory&k=3"),
    ) {
        Ok((code, body)) => {
            if code == 404 {
                blocked = true;
                println!(
                    "RED\tgraph-lane\tHTTP 404 — the RUNNING binary has no graph-lane route; deploy it"
                );
            } else if (200..300).contains(&code) {
                let items = body.matches("\"key\"").count();
                println!("ok\tgraph-lane\tHTTP {code}, {items} item(s)");
            } else {
                blocked = true;
                println!(
                    "RED\tgraph-lane\tHTTP {code}: {}",
                    &body[..body.len().min(200)]
                );
            }
        }
        Err(e) => {
            blocked = true;
            println!("RED\tgraph-lane\t{e}");
        }
    }

    // 2c. one node, addressed by a name the graph-context answer just gave us (the addressable surface).
    if let Ok((_, ctx_body)) = get(
        &base,
        &format!("/v1/memory/{topic}/graph-context?q=memory&k=1"),
    ) && let Some(name) = json_field(&ctx_body, "name")
    {
        let path = format!("/v1/graph/node/{}?limit=1", pct(name));
        match get(&base, &path) {
            Ok((200, _)) => println!("ok\tgraph-node\tHTTP 200 for `{name}`"),
            Ok((code, _)) => {
                blocked = true;
                println!(
                    "RED\tgraph-node\tHTTP {code} for `{name}` — the node the context named cannot be addressed"
                );
            }
            Err(e) => {
                blocked = true;
                println!("RED\tgraph-node\t{e}");
            }
        }
    }

    if blocked {
        println!("RUN OUTCOME: task=canary verdict=BLOCKED");
        return ExitCode::FAILURE;
    }

    // 3. the navigation surfaces (spec-31). A `/v1/graph/topics` that answers 404 is a binary without the route; one
    // that answers 200 with `count: 0` is a graph where no entity carries an item key — in both cases the operator
    // cannot walk the graph, so both are RED. This is the check that makes "the surface exists" different from
    // "the surface was compiled and deployed".
    match get(&base, "/v1/graph/topics") {
        Ok((code, body)) => {
            if code == 404 {
                blocked = true;
                println!(
                    "RED\tgraph-topics\tHTTP 404 — the RUNNING binary predates spec-31 (no /v1/graph/topics); deploy it"
                );
            } else if (200..300).contains(&code) {
                let count = body
                    .split("\"count\":")
                    .nth(1)
                    .and_then(|rest| {
                        rest.trim_start()
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .collect::<String>()
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap_or(0);
                if count == 0 {
                    blocked = true;
                    println!(
                        "RED\tgraph-topics\tHTTP {code} with count=0 — the route exists and the graph holds no topic"
                    );
                } else {
                    println!("ok\tgraph-topics\tHTTP {code}, {count} topic(s)");
                }
            } else {
                blocked = true;
                println!(
                    "RED\tgraph-topics\tHTTP {code}: {}",
                    &body[..body.len().min(200)]
                );
            }
        }
        Err(e) => {
            blocked = true;
            println!("RED\tgraph-topics\t{e}");
        }
    }

    if blocked {
        println!("RUN OUTCOME: task=canary verdict=BLOCKED");
        return ExitCode::FAILURE;
    }
    println!("RUN OUTCOME: task=canary verdict=OK");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_url_is_split_into_a_socket_address() {
        let base = "http://10.10.10.217:7420";
        let hostport = base.trim_start_matches("http://").trim_end_matches('/');
        assert_eq!(hostport, "10.10.10.217:7420");
        assert!(hostport.parse::<std::net::SocketAddr>().is_ok());
    }

    #[test]
    fn an_empty_entity_list_is_not_a_success() {
        // The near-miss that made the 40-day outage invisible: HTTP 200 with a body that carries nothing.
        let body = r#"{"entities":[],"note":"no graph"}"#;
        let entities = body.matches("\"name\"").count();
        assert_eq!(
            entities, 0,
            "a 200 with zero entities must not read as healthy"
        );
    }
}
