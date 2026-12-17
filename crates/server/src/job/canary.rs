//! `amem job canary` — asks the live service what its consumers ask, in the binary.
//!
//! Mirror of `cargo xtask canary` / the retired deploy shell probe for hosts that run only the
//! deployed binary (no repo checkout): health identity + graph capability, graph-context with
//! real entities, graph-lane, graph topics. Any failure prints `RED<TAB>check<TAB>reason` and the
//! command exits 1; success prints `ok` rows and exits 0.

use serde_json::Value;

pub struct Args {
    pub url: String,
    pub token: Option<String>,
    pub topic: String,
}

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

/// Graph-context verdict: (ok, detail). A 200 with zero entities is NOT ok.
pub fn judge_graph_context(status: u16, body: &str) -> (bool, String) {
    let entities = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("entities")
                .and_then(|e| e.as_array())
                .map(|a| a.len())
        })
        .unwrap_or(0);
    if (200..300).contains(&status) && entities > 0 {
        (true, format!("HTTP {status}, {entities} entit(ies)"))
    } else if status == 404 {
        (
            false,
            "HTTP 404 — the `entity-graph` feature is not in the RUNNING binary".into(),
        )
    } else if (200..300).contains(&status) {
        (false, format!("HTTP {status} with ZERO entities"))
    } else {
        (
            false,
            format!("HTTP {status}: {}", &body[..body.len().min(200)]),
        )
    }
}

/// Graph-topics verdict: a 200 with zero topics is NOT ok.
pub fn judge_topics(status: u16, body: &str) -> (bool, String) {
    let v = serde_json::from_str::<Value>(body).ok();
    let count = v
        .as_ref()
        .and_then(|v| {
            v.get("count").and_then(|c| c.as_u64()).or_else(|| {
                v.get("topics")
                    .and_then(|t| t.as_array().map(|a| a.len() as u64))
            })
        })
        .unwrap_or(0);
    if (200..300).contains(&status) && count > 0 {
        (true, format!("HTTP {status}, {count} topic(s)"))
    } else if status == 404 {
        (
            false,
            "HTTP 404 — the RUNNING binary has no /v1/graph/topics; deploy it".into(),
        )
    } else if (200..300).contains(&status) {
        (
            false,
            format!("HTTP {status} with count=0 — the graph holds no topic"),
        )
    } else {
        (
            false,
            format!("HTTP {status}: {}", &body[..body.len().min(200)]),
        )
    }
}

fn git_head_short() -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

pub async fn run(args: Args) -> i32 {
    let base = args.url.trim_end_matches('/').to_string();
    let topic = if args.topic.trim().is_empty() {
        "workspace".to_string()
    } else {
        args.topic.trim().to_string()
    };
    let token = crate::job::consolidate::resolve_token(args.token.as_deref());
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(t) = &token
        && let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {t}"))
    {
        headers.insert(reqwest::header::AUTHORIZATION, v);
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut blocked = false;

    // 1. health + identity
    match client.get(format!("{base}/v1/health")).send().await {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if code != 200 || v.get("status").and_then(|s| s.as_str()) != Some("ok") {
                blocked = true;
                println!("RED\thealth\tHTTP {code}");
            } else {
                let serving = v
                    .pointer("/flags/entity_graph_serving")
                    .and_then(|b| b.as_bool());
                match serving {
                    Some(true) => println!("ok\thealth\tHTTP 200, graph serving"),
                    Some(false) => {
                        blocked = true;
                        println!(
                            "RED\thealth\tentity_graph_serving is false — the graph is not serving"
                        );
                    }
                    None => println!(
                        "ok\thealth\tHTTP 200 (no entity_graph_serving flag: older binary)"
                    ),
                }
                if v.pointer("/build/git_dirty").and_then(|b| b.as_bool()) == Some(true) {
                    blocked = true;
                    println!(
                        "RED\tidentity\tthe RUNNING binary was built from a DIRTY tree — deploy a clean build"
                    );
                }
                if let (Some(deployed), Some(head)) = (
                    v.pointer("/build/git_hash").and_then(|h| h.as_str()),
                    git_head_short(),
                ) && deployed != head
                {
                    println!("pending-deploy\tidentity\trunning {deployed}, HEAD {head}");
                }
            }
        }
        Err(e) => {
            blocked = true;
            println!("RED\thealth\t{e}");
        }
    }

    // 2. graph-context with entities
    match client
        .get(format!(
            "{base}/v1/memory/{}/graph-context?q=memory&k=5",
            pct(&topic)
        ))
        .headers(headers.clone())
        .send()
        .await
    {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let (ok, detail) = judge_graph_context(code, &text);
            if ok {
                println!("ok\tgraph-context\t{detail}");
            } else {
                blocked = true;
                println!("RED\tgraph-context\t{detail}");
            }
        }
        Err(e) => {
            blocked = true;
            println!("RED\tgraph-context\t{e}");
        }
    }

    // 3. graph-lane route present and answering
    match client
        .get(format!(
            "{base}/v1/memory/{}/graph-lane?q=memory&k=3",
            pct(&topic)
        ))
        .headers(headers.clone())
        .send()
        .await
    {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            if (200..300).contains(&code) {
                let items = text.matches("\"key\"").count();
                println!("ok\tgraph-lane\tHTTP {code}, {items} item(s)");
            } else if code == 404 {
                blocked = true;
                println!(
                    "RED\tgraph-lane\tHTTP 404 — the RUNNING binary has no graph-lane route; deploy it"
                );
            } else {
                blocked = true;
                println!(
                    "RED\tgraph-lane\tHTTP {code}: {}",
                    &text[..text.len().min(200)]
                );
            }
        }
        Err(e) => {
            blocked = true;
            println!("RED\tgraph-lane\t{e}");
        }
    }

    // 4. graph topics
    match client
        .get(format!("{base}/v1/graph/topics"))
        .headers(headers)
        .send()
        .await
    {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let (ok, detail) = judge_topics(code, &text);
            if ok {
                println!("ok\tgraph-topics\t{detail}");
            } else {
                blocked = true;
                println!("RED\tgraph-topics\t{detail}");
            }
        }
        Err(e) => {
            blocked = true;
            println!("RED\tgraph-topics\t{e}");
        }
    }

    if blocked {
        println!("RUN OUTCOME: task=canary verdict=BLOCKED");
        1
    } else {
        println!("RUN OUTCOME: task=canary verdict=OK");
        0
    }
}

#[cfg(test)]
#[path = "canary_tests.rs"]
mod tests;
