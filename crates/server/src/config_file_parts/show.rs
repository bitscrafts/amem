/// A row of `config show`: dotted key, effective value (secrets redacted), source.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: &'static str,
    pub value: String,
    pub source: &'static str,
}

/// Effective settings and their origins (pure over `cfg` + an env lookup, for tests).
/// Precedence: environment variable > `amem.json` > default (CLI flags are not present for `show`).
pub fn effective_rows(
    cfg: Option<&AmemConfigFile>,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Vec<Row> {
    fn pick(
        env: &str,
        env_lookup: &dyn Fn(&str) -> Option<String>,
        file_val: Option<String>,
        default: &str,
        secret: bool,
    ) -> (String, &'static str) {
        let fmt = |v: String| if secret { redact(&v) } else { v };
        if let Some(v) = env_lookup(env)
            && !v.is_empty()
        {
            return (fmt(v), "env");
        }
        if let Some(v) = file_val {
            return (fmt(v), "file");
        }
        if secret {
            ("(unset)".into(), "default")
        } else {
            (default.to_string(), "default")
        }
    }
    let g = cfg;
    let mut rows = Vec::new();
    let (v, s) = pick(
        "AGENT_MEMORY_BIND_ADDR",
        env_lookup,
        g.and_then(|c| c.bind.addr.clone()),
        "0.0.0.0",
        false,
    );
    rows.push(Row {
        key: "bind.addr",
        value: v,
        source: s,
    });
    let (v, s) = pick(
        "AGENT_MEMORY_BIND_PORT",
        env_lookup,
        g.and_then(|c| c.bind.port.map(|p| p.to_string())),
        "7420",
        false,
    );
    rows.push(Row {
        key: "bind.port",
        value: v,
        source: s,
    });
    let (v, s) = pick(
        "AGENT_MEMORY_DATA_DIR",
        env_lookup,
        g.and_then(|c| c.data_dir.clone()),
        "(required, unset)",
        false,
    );
    rows.push(Row {
        key: "data_dir",
        value: v,
        source: s,
    });
    let (v, s) = pick(
        "AGENT_MEMORY_BEARER_TOKEN",
        env_lookup,
        g.and_then(|c| c.auth.bearer_token.clone()),
        "(unset)",
        true,
    );
    rows.push(Row {
        key: "auth.bearer_token",
        value: v,
        source: s,
    });
    let (v, s) = pick(
        "AGENT_MEMORY_INSECURE_NO_AUTH",
        env_lookup,
        g.and_then(|c| c.auth.insecure_no_auth.map(|b| b.to_string())),
        "false",
        false,
    );
    rows.push(Row {
        key: "auth.insecure_no_auth",
        value: v,
        source: s,
    });
    let (v, s) = pick(
        "AGENT_MEMORY_ALLOWED_HOSTS",
        env_lookup,
        g.and_then(|c| c.allowed_hosts.clone().map(|h| h.join(","))),
        "localhost,127.0.0.1,::1",
        false,
    );
    rows.push(Row {
        key: "allowed_hosts",
        value: v,
        source: s,
    });
    for (key, file_val, env, default) in [
        (
            "features.entity_graph",
            g.and_then(|c| c.features.entity_graph.map(|b| b.to_string())),
            "AGENT_MEMORY_ENTITY_GRAPH",
            "false",
        ),
        (
            "features.concept_graph",
            g.and_then(|c| c.features.concept_graph.map(|b| b.to_string())),
            "AGENT_MEMORY_CONCEPT_GRAPH",
            "true",
        ),
        (
            "features.telemetry",
            g.and_then(|c| c.features.telemetry.map(|b| b.to_string())),
            "AGENT_MEMORY_TELEMETRY",
            "true",
        ),
    ] {
        let (v, s) = pick(env, env_lookup, file_val, default, false);
        rows.push(Row {
            key,
            value: v,
            source: s,
        });
    }
    let (v, s) = pick(
        LLM_KEY_ENV,
        env_lookup,
        g.and_then(|c| c.llm.api_key.clone()),
        "(unset)",
        true,
    );
    rows.push(Row {
        key: "llm.api_key",
        value: v,
        source: s,
    });
    let (code_value, code_source) = match g.and_then(|c| {
        if c.code.repos.is_empty() {
            None
        } else {
            Some(&c.code.repos)
        }
    }) {
        Some(repos) => (
            repos
                .iter()
                .map(|r| format!("{}={}", r.name, r.path))
                .collect::<Vec<_>>()
                .join(","),
            "file",
        ),
        None => ("(none)".to_string(), "default"),
    };
    rows.push(Row {
        key: "code.repos",
        value: code_value,
        source: code_source,
    });
    rows
}

fn redact(secret: &str) -> String {
    if secret.trim().is_empty() {
        "(empty)".to_string()
    } else {
        "***".to_string()
    }
}

/// `amem config show [--json]`.
pub fn run_show(flag: Option<&Path>, json: bool) -> i32 {
    let path = resolve_config_path(flag);
    let cfg = match path.as_deref() {
        Some(p) => match load_config(p) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("config\tBLOCKED\t{e}");
                return 2;
            }
        },
        None => None,
    };
    let env_lookup = |k: &str| std::env::var(k).ok();
    let rows = effective_rows(cfg.as_ref(), &env_lookup);
    if json {
        let mut map = serde_json::Map::new();
        for r in &rows {
            map.insert(
                r.key.to_string(),
                serde_json::json!({ "value": r.value, "source": r.source }),
            );
        }
        println!(
            "{}",
            serde_json::json!({
                "config_file": path.as_ref().map(|p| p.display().to_string()),
                "settings": map,
            })
        );
    } else {
        println!(
            "config\t{}",
            path.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(none)".into())
        );
        for r in &rows {
            println!("{}\t{}\t{}", r.key, r.value, r.source);
        }
    }
    0
}

/// `amem config check`.
pub fn run_check(flag: Option<&Path>) -> i32 {
    match resolve_config_path(flag) {
        None => {
            println!("config\tOK\tno amem.json found; env/flags only");
            0
        }
        Some(path) => match load_config(&path) {
            Ok(_) => {
                println!("config\tOK\t{}", path.display());
                0
            }
            Err(e) => {
                eprintln!("config\tBLOCKED\t{e}");
                2
            }
        },
    }
}

