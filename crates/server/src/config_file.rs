//! `amem.json` — the configuration file, its precedence, and `amem config show|check`.
//!
//! Precedence for every setting: CLI flag > environment variable > `amem.json` > built-in default.
//! The file is found by `--config <path>`, else `AMEM_CONFIG`, else `$XDG_CONFIG_HOME/amem/amem.json`
//! (or `~/.config/amem/amem.json`) when it exists. Unknown keys are refused: a typo in `data_dir`
//! must fail loudly, not silently run with the default.
//!
//! Serving a store applies the file by adding the missing flags to the argv before clap parses it,
//! only for a key that is neither on the command line nor in its environment variable. Secrets may
//! be written inline (`auth.bearer_token`, `llm.api_key`) or left to the environment; `config show`
//! always redacts them.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AmemConfigFile {
    #[serde(default)]
    pub bind: BindCfg,
    pub data_dir: Option<String>,
    #[serde(default)]
    pub auth: AuthCfg,
    pub allowed_hosts: Option<Vec<String>>,
    #[serde(default)]
    pub features: FeaturesCfg,
    #[serde(default)]
    pub llm: LlmCfg,
    /// spec-45: repositories whose code graph is refreshed by `amem job code-refresh`.
    #[serde(default)]
    pub code: CodeCfg,
}

/// `code.*` — the code-graph registry.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeCfg {
    #[serde(default)]
    pub repos: Vec<CodeRepo>,
}

/// One indexed repository: `name` is the repo key in the graph, `path` its absolute root.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CodeRepo {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindCfg {
    pub addr: Option<String>,
    pub port: Option<u16>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthCfg {
    pub bearer_token: Option<String>,
    pub insecure_no_auth: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeaturesCfg {
    pub entity_graph: Option<bool>,
    pub concept_graph: Option<bool>,
    pub telemetry: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmCfg {
    pub api_key: Option<String>,
}

pub const CONFIG_FLAG: &str = "--config";
pub const CONFIG_ENV: &str = "AMEM_CONFIG";
/// Environment variable carrying the LLM API key (same name core reads).
const LLM_KEY_ENV: &str = "AGENT_MEMORY_LLM_API_KEY";
const SUBCOMMANDS: &[&str] = &["metrics", "entity-graph", "graph", "index", "job", "config"];

/// `$XDG_CONFIG_HOME/amem/amem.json` or `~/.config/amem/amem.json`.
pub fn default_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("amem").join("amem.json"))
}

/// Resolve the config path: explicit flag, then `AMEM_CONFIG`, then the default when it exists.
pub fn resolve_config_path(flag: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = flag {
        return Some(p.to_path_buf());
    }
    if let Some(v) = std::env::var_os(CONFIG_ENV)
        && !v.is_empty()
    {
        return Some(PathBuf::from(v));
    }
    default_config_path().filter(|p| p.is_file())
}

/// Read and validate a config file: JSON object, unknown keys refused, absolute `data_dir`.
pub fn load_config(path: &Path) -> Result<AmemConfigFile, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read config {}: {e}", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("config {} is not valid JSON: {e}", path.display()))?;
    if !value.is_object() {
        return Err(format!("config {} must be a JSON object", path.display()));
    }
    let cfg: AmemConfigFile = serde_json::from_value(value)
        .map_err(|e| format!("config {} rejected: {e}", path.display()))?;
    validate(&cfg)?;
    Ok(cfg)
}

/// Structural checks that must hold before the server runs with this file.
pub fn validate(cfg: &AmemConfigFile) -> Result<(), String> {
    if let Some(d) = &cfg.data_dir
        && !Path::new(d).is_absolute()
    {
        return Err(format!(
            "data_dir must be an absolute path, got {d:?} (a relative path is refused before any store is opened)"
        ));
    }
    if let Some(h) = &cfg.allowed_hosts
        && h.iter().any(|x| x.trim().is_empty())
    {
        return Err("allowed_hosts must not contain empty entries".into());
    }
    Ok(())
}

fn flag_present(args: &[OsString], flag: &str) -> bool {
    let prefix = format!("{flag}=");
    args.iter().any(|a| {
        let s = a.to_string_lossy();
        s == flag || s.starts_with(&prefix)
    })
}

/// First positional argument (a subcommand name), if any.
fn first_subcommand(args: &[OsString]) -> Option<String> {
    let mut skip_next = false;
    for a in args.iter().skip(1) {
        let s = a.to_string_lossy();
        if skip_next {
            skip_next = false;
            continue;
        }
        if s == "--config" {
            skip_next = true;
            continue;
        }
        if s.starts_with('-') {
            continue;
        }
        return Some(s.to_string());
    }
    None
}

/// Config path named on the command line (`--config <p>` or `--config=<p>`).
fn config_flag_from_args(args: &[OsString]) -> Option<PathBuf> {
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        let s = a.to_string_lossy();
        if s == CONFIG_FLAG {
            return it.next().map(PathBuf::from);
        }
        if let Some(rest) = s.strip_prefix(&format!("{CONFIG_FLAG}=")) {
            return Some(PathBuf::from(rest));
        }
    }
    None
}

/// Inject a config-file value as a flag unless the flag or its env var is already explicit.
fn push_if_missing(
    args: &mut Vec<OsString>,
    flag: &str,
    env: &str,
    value: Option<String>,
    env_lookup: &dyn Fn(&str) -> bool,
) {
    if let Some(v) = value
        && !flag_present(args, flag)
        && !env_lookup(env)
    {
        args.push(OsString::from(flag));
        args.push(OsString::from(v));
    }
}

fn bool_str(b: bool) -> String {
    if b { "true" } else { "false" }.to_string()
}

/// Pure injection builder (testable): returns the argv with the file's values filling the gaps.
pub fn inject_from_file(
    mut args: Vec<OsString>,
    cfg: &AmemConfigFile,
    env_present: &dyn Fn(&str) -> bool,
) -> Vec<OsString> {
    push_if_missing(
        &mut args,
        "--bind-addr",
        "AGENT_MEMORY_BIND_ADDR",
        cfg.bind.addr.clone(),
        env_present,
    );
    push_if_missing(
        &mut args,
        "--bind-port",
        "AGENT_MEMORY_BIND_PORT",
        cfg.bind.port.map(|p| p.to_string()),
        env_present,
    );
    push_if_missing(
        &mut args,
        "--data-dir",
        "AGENT_MEMORY_DATA_DIR",
        cfg.data_dir.clone(),
        env_present,
    );
    push_if_missing(
        &mut args,
        "--bearer-token",
        "AGENT_MEMORY_BEARER_TOKEN",
        cfg.auth.bearer_token.clone(),
        env_present,
    );
    if cfg.auth.insecure_no_auth == Some(true)
        && !flag_present(&args, "--insecure-no-auth")
        && !env_present("AGENT_MEMORY_INSECURE_NO_AUTH")
    {
        args.push(OsString::from("--insecure-no-auth"));
    }
    push_if_missing(
        &mut args,
        "--entity-graph",
        "AGENT_MEMORY_ENTITY_GRAPH",
        cfg.features.entity_graph.map(bool_str),
        env_present,
    );
    push_if_missing(
        &mut args,
        "--concept-graph",
        "AGENT_MEMORY_CONCEPT_GRAPH",
        cfg.features.concept_graph.map(bool_str),
        env_present,
    );
    args
}

/// Apply the settings that are not clap flags (global overrides read by core/mcp) — only when the
/// matching environment variable is absent, so env still wins over the file.
pub fn apply_global_overrides(cfg: &AmemConfigFile) {
    if let Some(hosts) = &cfg.allowed_hosts
        && std::env::var_os("AGENT_MEMORY_ALLOWED_HOSTS").is_none()
        && !hosts.is_empty()
    {
        agent_memory_mcp::set_allowed_hosts_override(hosts.clone());
    }
    if let Some(t) = cfg.features.telemetry
        && std::env::var_os(agent_memory_core::telemetry::TELEMETRY_ENV).is_none()
    {
        agent_memory_core::telemetry::set_enabled_override(Some(t));
    }
    if let Some(key) = &cfg.llm.api_key
        && !key.trim().is_empty()
        && std::env::var_os(LLM_KEY_ENV).is_none()
    {
        agent_memory_core::llm::set_api_key_override(Some(key.trim().to_string()));
    }
}

/// Entry point used by `main`: augment argv for serve mode from the config file, if one applies.
/// Subcommands are left untouched (they take their options from flags/env; `config` reads the file
/// itself).
pub fn augment_argv(args: Vec<OsString>) -> Result<Vec<OsString>, String> {
    if let Some(sub) = first_subcommand(&args)
        && SUBCOMMANDS.contains(&sub.as_str())
    {
        return Ok(args);
    }
    let flag = config_flag_from_args(&args);
    let Some(path) = resolve_config_path(flag.as_deref()) else {
        return Ok(args);
    };
    let cfg = load_config(&path)?;
    if std::env::var_os("AMEM_CONFIG").is_none() && flag.is_none() {
        // The default file is applied silently only when it exists; the caller logs it.
    }
    apply_global_overrides(&cfg);
    Ok(inject_from_file(args, &cfg, &|k| {
        std::env::var_os(k).is_some()
    }))
}

include!("config_file_parts/show.rs");

#[cfg(test)]
#[path = "config_file_tests.rs"]
mod tests;
