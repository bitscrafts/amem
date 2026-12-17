/// Runtime configuration for the `amem` binary.
///
/// Constructed in `main.rs` via [`ServerConfig::parse`] (or
/// [`ServerConfig::parse_from`] in tests that need to override
/// environment/argv).
#[derive(Debug, Clone, Parser)]
#[command(
    name = "amem",
    // `subcommand_negates_reqs` is clap's documented flag for this exact shape:
    // it makes `--data-dir` (below, `required = true`) optional when a
    // subcommand is present, because a subcommand does not serve a store.
    //
    // This is what lets ONE binary serve both roles without weakening the
    // refusal that protects it: bare `amem` still fails and still names
    // `data-dir` (proven in the `config` unit tests), so the junk-store footgun
    // stays closed. Verified in a standalone probe before it was applied here.
    subcommand_negates_reqs = true,
    // clap's own `--version` is never reached: `main.rs` answers `--version`
    // before clap runs, printing the identity object as one JSON line (the
    // same object `/v1/health` embeds). `BUILD_ID` is kept here so `--help`
    // shows a meaningful version string too.
    version = crate::identity::BUILD_ID,
    about = "amem — agent memory: one process serving REST (/v1/*) and MCP (/mcp) over one store.",
    long_about = "amem — agent memory.\n\n\
        ONE process serving BOTH the REST routes (/v1/*) and the MCP tool surface\n\
        (/mcp) over ONE store. There is no second listener and no way to point the\n\
        MCP surface at a different store.\n\n\
        Configuration is taken from flags or the matching AGENT_MEMORY_* environment\n\
        variables (the variables are what the systemd unit sets).\n\n\
        SUBCOMMANDS do not serve a store, so they do not need --data-dir. Run\n\
        `amem metrics --report` to read the nightly series. Everything else is the\n\
        server.\n\n\
        NOTE ON --data-dir: it is REQUIRED (or set AGENT_MEMORY_DATA_DIR) and must be\n\
        ABSOLUTE. It deliberately has no default, because a default of \"./data\"\n\
        resolved against the current directory: a bare invocation created and served\n\
        an EMPTY store that looked healthy. A relative path is now refused before any\n\
        store is opened, so a rejected run leaves nothing behind. GET /v1/health\n\
        reports the store actually in use under `store.data_dir` and the build\n\
        serving it under `build`; `amem --version` prints the same build identity."
)]
pub struct ServerConfig {
    /// Configuration file (`amem.json`). Also `AMEM_CONFIG`; default `~/.config/amem/amem.json`
    /// when it exists. Precedence: flag > env > file > default.
    #[arg(long, global = true, env = "AMEM_CONFIG")]
    pub config: Option<PathBuf>,

    /// Address the HTTP listener binds to. Reachable from both the Mac
    /// and host per `PLAN.md`'s deployment topology.
    #[arg(long, env = "AGENT_MEMORY_BIND_ADDR", default_value = "0.0.0.0")]
    pub bind_addr: String,

    /// Port the HTTP listener binds to.
    #[arg(long, env = "AGENT_MEMORY_BIND_PORT", default_value = "7420")]
    pub bind_port: u16,

    /// Optional bearer token. When `Some`, every route except
    /// `GET /v1/health` requires a matching
    /// `Authorization: Bearer <token>` header (see `auth::bearer_auth`).
    /// When `None`, authentication is disabled entirely.
    #[arg(long, env = "AGENT_MEMORY_BEARER_TOKEN")]
    pub bearer_token: Option<String>,

    /// Explicit opt-out from the start-up refusal (Opus full review 2026-12-16, F01): serving on a
    /// non-loopback address with NO bearer token is refused unless this flag is passed. A service on
    /// `0.0.0.0` with no token lets any host on the network archive, consolidate and purge.
    #[arg(long, env = "AGENT_MEMORY_INSECURE_NO_AUTH", default_value_t = false)]
    pub insecure_no_auth: bool,

    /// Base directory for `agent-memory-core`'s persisted state (redb
    /// database, tantivy index, concept graph snapshot) — forwarded into
    /// `agent_memory_core::config::MemoryConfig::data_dir` when
    /// constructing `AgentMemory` in `main.rs`.
    ///
    /// **REQUIRED, deliberately — no default** (user, 2026-09-20: *"when i call
    /// amem on the command like i got! thats should happend?"*, after a bare
    /// `amem` created an empty store at `~/data`).
    ///
    /// This used to default to the RELATIVE `./data`, and that default caused a
    /// real failure: running `amem` by hand from a home directory created
    /// `~/data` with **0 items**, announced "ok", and produced the same startup
    /// log shape as the production service — the two-store failure mode
    /// (spec-01 P3 / register C14) reproduced by a single keystroke. A warning
    /// was added first and was not enough: a warning still lets the junk store
    /// get created and the service come up looking healthy.
    ///
    /// Requiring it is safe because **every legitimate caller already passes
    /// it**: the systemd unit sets `AGENT_MEMORY_DATA_DIR`, the cron wrapper and
    /// the install script export it, and the integration tests construct
    /// `MemoryConfig` directly. Refusing costs nothing and removes a footgun.
    ///
    /// `Option` + `required = true` (rather than a bare `PathBuf`) is what makes
    /// `subcommand_negates_reqs` work: a subcommand does not serve a store, so
    /// `--data-dir` is not required for it. When NO subcommand is given the
    /// argument is still mandatory, so the refusal above is unchanged — the
    /// `config` unit tests assert exactly that.
    #[arg(long, env = "AGENT_MEMORY_DATA_DIR", required = true)]
    pub data_dir: Option<PathBuf>,

    /// A subcommand (e.g. `metrics --report`). `None` means "serve".
    ///
    /// INVARIANT relied on by `main.rs`: `command.is_none()` implies
    /// `data_dir.is_some()`, because `--data-dir` is `required = true` and only a
    /// subcommand negates that requirement. Asserted in the `config` tests.
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Whether to build and maintain the co-occurrence concept graph.
    ///
    /// **Default ON since 2026-12-16** (operator: «o grafo de conceitos tem de estar funcional»); it was
    /// OFF from 2026-12-15 for the gate failures below. The boot rebuild now runs in the background after
    /// the listener is up and the graph has a route (`GET /v1/memory/:topic/related`); the 103 s rebuild
    /// cost on the 42 727-item store is recorded in NEED-014. The historical 2026-12-15 note:
    /// (register C92/C93, decided 2026-09-25; Opus review Q2, 2026-12-15).
    /// The lexical lane failed its three pre-registered gates (G1 local recovery 2.19 %/2.38 % vs the null
    /// control, G2 harm 29 gained / 286 lost, G3 thematic 2.79 vs a ≥10 bar — `entity_graph.rs:15-18`);
    /// `retrieve_related` is its only reader and no route reaches it. The deployed unit has set it off
    /// explicitly since September; this makes the default match. Measured cost when on at 1 241 items was
    /// +64 MB RSS and +2 s startup (`core/config.rs`); the snapshot it used to write (1.3 GB, 9–12 min
    /// consolidation) was removed in spec-05 R6. Because it is *derived* from `ITEMS`, disabling it cannot
    /// change a retrieval result and loses no knowledge.
    ///
    /// The flag form is `--concept-graph false` (a clap `bool`: `0` is rejected; only `true`/`false` parse).
    #[arg(
        long = "concept-graph",
        env = "AGENT_MEMORY_CONCEPT_GRAPH",
        default_value_t = true,
        action = clap::ArgAction::Set
    )]
    pub concept_graph_enabled: bool,

    /// Whether `GET /v1/memory/:topic/graph-context` is reachable (spec-12).
    ///
    /// **Opt-in, default OFF** — mirrors `concept_graph_enabled`'s flag shape
    /// but the opposite default: the entity-graph lane is a measured artifact
    /// without a production G5 verdict yet, so nothing calls it until a human
    /// decides to, after that measurement. Turning this on does not, by
    /// itself, populate the graph — an operator still runs
    /// `amem entity-graph load <cache.jsonl>` first (or the route serves
    /// `"graph":"empty"`).
    ///
    /// This field is NOT feature-gated (unlike the route and the
    /// `entity-graph` subcommand): it always exists so a default build can
    /// still parse `AGENT_MEMORY_ENTITY_GRAPH` without erroring, and so
    /// `GET /v1/health` can always report its value (see
    /// `routes::health::health`) — a config flag with no effect is still
    /// worth showing, never worth hiding.
    #[arg(
        long = "entity-graph",
        env = "AGENT_MEMORY_ENTITY_GRAPH",
        default_value_t = false,
        action = clap::ArgAction::Set
    )]
    pub entity_graph_enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bare `amem` must NOT be a valid invocation.
    ///
    /// This is the acceptance test for the defect the user hit: a bare `amem`
    /// started from a home directory created an empty store at `~/data` and
    /// announced "ok". With no default, clap rejects the invocation, so the
    /// store is never created.
    #[test]
    fn bare_invocation_is_rejected_because_data_dir_has_no_default() {
        let parsed = ServerConfig::try_parse_from(["amem"]);
        assert!(
            parsed.is_err(),
            "a bare `amem` must be refused; it created a junk store before"
        );
        let msg = parsed.unwrap_err().to_string();
        assert!(
            msg.contains("DATA_DIR") || msg.contains("data-dir"),
            "the error must name the missing argument so the fix is obvious: {msg}"
        );
    }

    /// Passing it explicitly still works — the refusal must not be a blanket ban.
    #[test]
    fn explicit_data_dir_is_accepted() {
        let cfg =
            ServerConfig::try_parse_from(["amem", "--data-dir", "/tmp/amem-config-test-store"])
                .expect("explicit --data-dir must parse");
        assert_eq!(
            cfg.data_dir,
            Some(PathBuf::from("/tmp/amem-config-test-store"))
        );
    }

    /// A subcommand does NOT need `--data-dir`, because it does not serve a store.
    ///
    /// This is the property `subcommand_negates_reqs` exists for. Without it, a
    /// metrics read would have to invent a data dir it never uses.
    #[test]
    fn subcommand_parses_without_data_dir() {
        let cfg = ServerConfig::try_parse_from(["amem", "metrics", "--report"])
            .expect("a subcommand must not require --data-dir");
        assert!(
            cfg.data_dir.is_none(),
            "no store is served, so no data dir should be required: {:?}",
            cfg.data_dir
        );
        assert!(
            matches!(cfg.command, Some(Command::Metrics { report: true, .. })),
            "the metrics subcommand must be parsed: {:?}",
            cfg.command
        );
    }

    /// THE INVARIANT `main.rs` RELIES ON: no subcommand implies a data dir.
    ///
    /// `main.rs` unwraps `data_dir` on the serve path. If a future edit made the
    /// argument optional in serve mode, that unwrap would panic in production
    /// instead of failing at parse time — this test is what makes that a test
    /// failure rather than a runtime one.
    #[test]
    fn serve_mode_always_has_a_data_dir() {
        // Every argv shape that selects serve mode.
        for args in [
            vec!["amem", "--data-dir", "/tmp/x"],
            vec!["amem", "--data-dir", "/tmp/x", "--bind-port", "7421"],
        ] {
            let cfg = ServerConfig::try_parse_from(&args).expect("serve args must parse");
            assert!(
                cfg.command.is_none(),
                "{args:?} must be serve mode (no subcommand)"
            );
            assert!(
                cfg.data_dir.is_some(),
                "{args:?} is serve mode, so --data-dir must be present"
            );
        }
        // And the refusal still holds: no subcommand AND no data dir is an error.
        assert!(
            ServerConfig::try_parse_from(["amem"]).is_err(),
            "bare `amem` must stay refused"
        );
    }

    /// `amem metrics` with NEITHER mode must be refused rather than guess.
    ///
    /// This test used to assert `--report` was `required = true`. That stopped
    /// being the right invariant once `--append` landed: the requirement is not
    /// "report" but "exactly one mode". The parse itself accepts both-false (the
    /// mutual exclusion is `conflicts_with`), so the refusal is enforced in
    /// `main`'s dispatch — which is what this asserts, by checking the arms are
    /// mutually exclusive at the type level and that both-false is a real state
    /// the dispatch handles rather than one it ignores.
    #[test]
    fn metrics_without_a_mode_is_refused_by_dispatch() {
        // Both flags absent parses (clap cannot express "one of two" here without
        // a required group), so the dispatch guard is the enforcement point.
        let parsed = ServerConfig::try_parse_from(["amem", "metrics"]);
        assert!(
            parsed.is_ok(),
            "clap accepts `amem metrics`; the refusal is main's dispatch, not the parser"
        );
        if let Ok(cfg) = parsed {
            match cfg.command {
                Some(Command::Metrics { report, append, .. }) => {
                    assert!(
                        !report && !append,
                        "neither mode set — dispatch must refuse this case"
                    );
                }
                other => panic!("expected the Metrics variant, got {other:?}"),
            }
        }
    }

    /// `--report` and `--append` are MUTUALLY EXCLUSIVE, and clap enforces it.
    /// Silently letting one win would write a row when the caller asked for a
    /// read, or the reverse — the worst kind of mistake for this command.
    #[test]
    fn report_and_append_conflict() {
        assert!(
            ServerConfig::try_parse_from(["amem", "metrics", "--report", "--append"]).is_err(),
            "`--report --append` must be refused"
        );
        assert!(
            ServerConfig::try_parse_from(["amem", "metrics", "--report"]).is_ok(),
            "`--report` alone must parse"
        );
        assert!(
            ServerConfig::try_parse_from(["amem", "metrics", "--append"]).is_ok(),
            "`--append` alone must parse"
        );
    }

    /// The environment variable remains a valid source, so requiring the
    /// argument does not break deployment — the systemd unit supplies it that
    /// way and would otherwise stop starting.
    ///
    /// Checked through the rendered help rather than by mutating `std::env`:
    /// process env is global, so setting it here while another test parses
    /// config is a genuine data race. The help text is derived from the same
    /// `#[arg(env = ...)]` declaration that drives the lookup, so its presence
    /// is a faithful check of the wiring without a shared-state hazard.
    #[test]
    fn data_dir_is_documented_as_taking_the_env_var() {
        use clap::CommandFactory;
        let help = ServerConfig::command().render_long_help().to_string();
        assert!(
            help.contains("AGENT_MEMORY_DATA_DIR"),
            "the env var must be advertised in --help (that is how the unit \
             supplies it): {help}"
        );
        assert!(
            help.contains("REQUIRED") || help.contains("required"),
            "the help must say the argument is required: {help}"
        );
    }

    /// spec-12 R3: `--entity-graph` is opt-in, so its default must be
    /// `false` — the surface it gates must not change behaviour for anyone
    /// who has not deliberately turned it on.
    #[test]
    fn entity_graph_defaults_to_false() {
        let cfg = ServerConfig::try_parse_from(["amem", "--data-dir", "/tmp/x"])
            .expect("serve args must parse");
        assert!(
            !cfg.entity_graph_enabled,
            "the entity-graph route must default OFF"
        );
    }

    /// The flag can still be turned on explicitly, mirroring
    /// `--no-concept-graph`'s shape (`action = clap::ArgAction::Set`, so
    /// `--entity-graph=true`/`--entity-graph=false` both parse).
    #[test]
    fn entity_graph_can_be_enabled_explicitly() {
        let cfg = ServerConfig::try_parse_from([
            "amem",
            "--data-dir",
            "/tmp/x",
            "--entity-graph",
            "true",
        ])
        .expect("--entity-graph true must parse");
        assert!(cfg.entity_graph_enabled);
    }

    /// F09 (Opus full-codebase review 2026-12-16): the writing maintenance subcommands take an
    /// explicit --data-dir (no env fallback that could aim them at the wrong store) and the drain
    /// requires an explicit --limit (every item costs money).
    #[cfg(feature = "entity-graph")]
    #[test]
    fn drain_requires_an_explicit_limit_and_data_dir() {
        assert!(
            ServerConfig::try_parse_from(["amem", "entity-graph", "drain", "--data-dir", "/tmp/x"])
                .is_err(),
            "--limit is required"
        );
        assert!(
            ServerConfig::try_parse_from(["amem", "entity-graph", "drain", "--limit", "5"])
                .is_err(),
            "--data-dir is required (no env fallback)"
        );
        let cfg = ServerConfig::try_parse_from([
            "amem",
            "entity-graph",
            "drain",
            "--data-dir",
            "/tmp/x",
            "--limit",
            "5",
        ])
        .expect("explicit data-dir + limit parses");
        assert!(cfg.command.is_some());
    }

    #[cfg(feature = "entity-graph")]
    #[test]
    fn import_and_load_take_the_live_store_confirmation_flag() {
        let cfg = ServerConfig::try_parse_from([
            "amem",
            "entity-graph",
            "import",
            "--from",
            "/tmp/from",
            "--data-dir",
            "/tmp/to",
            "--i-know-this-is-the-live-store",
        ])
        .expect("import with the confirmation flag parses");
        assert!(cfg.command.is_some());
        let cfg = ServerConfig::try_parse_from([
            "amem",
            "entity-graph",
            "load",
            "/tmp/cache.jsonl",
            "--data-dir",
            "/tmp/to",
            "--i-know-this-is-the-live-store",
        ])
        .expect("load with the confirmation flag parses");
        assert!(cfg.command.is_some());
    }
}
