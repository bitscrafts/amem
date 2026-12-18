//! Tests for `amem.json` loading, validation, precedence injection and `config show|check`.

use super::*;
use std::ffi::OsString;

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

fn write_cfg(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("amem.json");
    std::fs::write(&p, body).unwrap();
    p
}

#[test]
fn load_accepts_a_valid_file_and_parses_its_sections() {
    let tmp = tempfile::tempdir().unwrap();
    let p = write_cfg(
        tmp.path(),
        r#"{
          "bind": {"addr": "127.0.0.1", "port": 7420},
          "data_dir": "/var/lib/amem",
          "auth": {"bearer_token": "secret", "insecure_no_auth": false},
          "allowed_hosts": ["amem.lan", "localhost"],
          "features": {"entity_graph": true, "concept_graph": true, "telemetry": false},
          "llm": {"api_key": "k"}
        }"#,
    );
    let cfg = load_config(&p).expect("valid config");
    assert_eq!(cfg.bind.port, Some(7420));
    assert_eq!(cfg.data_dir.as_deref(), Some("/var/lib/amem"));
    assert_eq!(cfg.features.telemetry, Some(false));
    assert_eq!(
        cfg.allowed_hosts.as_deref(),
        Some(&["amem.lan".to_string(), "localhost".to_string()][..])
    );
}

#[test]
fn unknown_keys_and_non_object_and_relative_data_dir_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let unknown = write_cfg(tmp.path(), r#"{"data_dir": "/abs", "typo_key": 1}"#);
    let e = load_config(&unknown).expect_err("unknown key must be refused");
    assert!(
        e.contains("typo_key"),
        "error must name the unknown key: {e}"
    );
    std::fs::write(&unknown, r#"["not", "an", "object"]"#).unwrap();
    let e = load_config(&unknown).expect_err("array must be refused");
    assert!(e.contains("JSON object"), "error must say object: {e}");
    let rel = write_cfg(tmp.path(), r#"{"data_dir": "relative/store"}"#);
    let e = load_config(&rel).expect_err("relative data_dir must be refused");
    assert!(e.contains("absolute"), "error must say absolute: {e}");
    let bad_type = write_cfg(tmp.path(), r#"{"bind": {"port": "not-a-number"}}"#);
    assert!(
        load_config(&bad_type).is_err(),
        "wrong type must be refused"
    );
}

#[test]
fn inject_fills_missing_flags_and_never_overrides_flag_or_env() {
    let tmp = tempfile::tempdir().unwrap();
    let p = write_cfg(
        tmp.path(),
        r#"{
          "bind": {"addr": "127.0.0.1", "port": 7421},
          "data_dir": "/srv/amem",
          "auth": {"bearer_token": "tok", "insecure_no_auth": true},
          "features": {"entity_graph": true, "concept_graph": false}
        }"#,
    );
    let cfg = load_config(&p).unwrap();
    let none_env = |_: &str| false;
    let args = inject_from_file(os(&["amem"]), &cfg, &none_env);
    let s: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().to_string())
        .collect();
    assert!(
        s.windows(2).any(|w| w == ["--bind-addr", "127.0.0.1"]),
        "{s:?}"
    );
    assert!(s.windows(2).any(|w| w == ["--bind-port", "7421"]), "{s:?}");
    assert!(
        s.windows(2).any(|w| w == ["--data-dir", "/srv/amem"]),
        "{s:?}"
    );
    assert!(
        s.windows(2).any(|w| w == ["--bearer-token", "tok"]),
        "{s:?}"
    );
    assert!(s.iter().any(|a| a == "--insecure-no-auth"), "{s:?}");
    assert!(
        s.windows(2).any(|w| w == ["--entity-graph", "true"]),
        "{s:?}"
    );
    assert!(
        s.windows(2).any(|w| w == ["--concept-graph", "false"]),
        "{s:?}"
    );

    // A flag on the command line wins: the file's port must not be appended.
    let cli = os(&["amem", "--bind-port", "9999"]);
    let args = inject_from_file(cli, &cfg, &none_env);
    let s: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().to_string())
        .collect();
    assert!(s.windows(2).any(|w| w == ["--bind-port", "9999"]), "{s:?}");
    assert!(!s.windows(2).any(|w| w == ["--bind-port", "7421"]), "{s:?}");

    // An environment variable wins over the file.
    let env_port = |k: &str| k == "AGENT_MEMORY_BIND_PORT";
    let args = inject_from_file(os(&["amem"]), &cfg, &env_port);
    let s: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().to_string())
        .collect();
    assert!(!s.windows(2).any(|w| w == ["--bind-port", "7421"]), "{s:?}");
    assert!(
        s.windows(2).any(|w| w == ["--data-dir", "/srv/amem"]),
        "{s:?}"
    );
}

#[test]
fn effective_rows_precedence_env_over_file_over_default_and_secrets_redacted() {
    let tmp = tempfile::tempdir().unwrap();
    let p = write_cfg(
        tmp.path(),
        r#"{
          "bind": {"port": 7422},
          "data_dir": "/file/store",
          "auth": {"bearer_token": "file-token"},
          "features": {"telemetry": false},
          "llm": {"api_key": "file-key"}
        }"#,
    );
    let cfg = load_config(&p).unwrap();
    let env = |k: &str| match k {
        "AGENT_MEMORY_BIND_ADDR" => Some("10.0.0.5".to_string()),
        "AGENT_MEMORY_BEARER_TOKEN" => Some("env-token".to_string()),
        _ => None,
    };
    let rows = effective_rows(Some(&cfg), &env);
    let get = |key: &str| rows.iter().find(|r| r.key == key).unwrap().clone();
    assert_eq!(get("bind.addr").value, "10.0.0.5");
    assert_eq!(get("bind.addr").source, "env");
    assert_eq!(get("bind.port").value, "7422");
    assert_eq!(get("bind.port").source, "file");
    assert_eq!(get("data_dir").value, "/file/store");
    assert_eq!(get("data_dir").source, "file");
    assert_eq!(get("auth.bearer_token").value, "***");
    assert_eq!(
        get("auth.bearer_token").source,
        "env",
        "env must win over file"
    );
    assert_eq!(get("features.telemetry").value, "false");
    assert_eq!(get("features.telemetry").source, "file");
    assert_eq!(get("features.concept_graph").source, "default");
    assert_eq!(get("llm.api_key").value, "***");
    assert_eq!(get("llm.api_key").source, "file");
    assert_eq!(rows.len(), 11, "spec-45 adds code.repos");
    // No secret value ever appears in any row.
    assert!(
        rows.iter()
            .all(|r| !r.value.contains("token") && !r.value.contains("file-key"))
    );
}

#[test]
fn check_and_show_report_the_file_state() {
    let tmp = tempfile::tempdir().unwrap();
    let good = write_cfg(tmp.path(), r#"{"data_dir": "/abs/store"}"#);
    assert_eq!(run_check(Some(&good)), 0);
    assert_eq!(run_show(Some(&good), true), 0);
    let bad = tmp.path().join("bad.json");
    std::fs::write(&bad, r#"{"nope": true}"#).unwrap();
    assert_eq!(run_check(Some(&bad)), 2);
    assert_eq!(run_check(Some(&tmp.path().join("missing.json"))), 2);
}

#[test]
fn config_subcommands_parse_without_a_data_dir_and_config_flag_parses_for_serve() {
    use clap::Parser;
    for args in [
        vec!["amem", "config", "show"],
        vec!["amem", "config", "show", "--json"],
        vec!["amem", "config", "check"],
    ] {
        let cfg = crate::config::ServerConfig::try_parse_from(&args)
            .unwrap_or_else(|e| panic!("{args:?} must parse: {e}"));
        assert!(
            cfg.data_dir.is_none(),
            "{args:?} must not require --data-dir"
        );
        assert!(matches!(
            cfg.command,
            Some(crate::config::Command::Config { .. })
        ));
    }
    let cfg = crate::config::ServerConfig::try_parse_from([
        "amem",
        "--config",
        "/etc/amem/amem.json",
        "--data-dir",
        "/tmp/x",
    ])
    .expect("serve with --config parses");
    assert_eq!(
        cfg.config.as_deref(),
        Some(Path::new("/etc/amem/amem.json"))
    );
    assert_eq!(cfg.data_dir.as_deref(), Some(Path::new("/tmp/x")));
}

#[test]
fn first_subcommand_finds_the_command_and_skips_the_config_value() {
    assert_eq!(first_subcommand(&os(&["amem"])), None);
    assert_eq!(
        first_subcommand(&os(&[
            "amem",
            "--config",
            "/a/b.json",
            "job",
            "consolidate"
        ])),
        Some("job".into())
    );
    assert_eq!(
        first_subcommand(&os(&["amem", "--config=/a/b.json", "config", "show"])),
        Some("config".into())
    );
}

#[test]
fn code_repos_from_file_are_shown_and_unknown_keys_are_refused() {
    let cfg: AmemConfigFile = serde_json::from_str(
        r#"{"code":{"repos":[{"name":"pi-improved","path":"/podman/_projects/pi-improved"}]}}"#,
    )
    .expect("code.repos parses");
    let rows = effective_rows(Some(&cfg), &|_| None);
    let row = rows.iter().find(|r| r.key == "code.repos").expect("row");
    assert_eq!(row.value, "pi-improved=/podman/_projects/pi-improved");
    assert_eq!(row.source, "file");
    let bad: Result<AmemConfigFile, _> =
        serde_json::from_str(r#"{"code":{"repos":[{"name":"x","pth":"/y"}]}}"#);
    assert!(
        bad.is_err(),
        "unknown key inside a code.repos entry must be refused"
    );
}
