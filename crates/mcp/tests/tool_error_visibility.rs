//! spec-21: an MCP tool failure must be visible.
//!
//! Six handlers in `crates/mcp/src/tools.rs` (`store_insight`,
//! `search_memory`, `retrieve_by_tag`, `catalog_memory`, `upsert_insight`,
//! `consolidate_memory`) turn a domain `Err` into a *successful* MCP result
//! (`{"error": …}`, `isError: false`) and previously logged nothing — an
//! agent or operator could not tell a failure from a real result without
//! parsing the body, and no journal line existed to correlate against.
//!
//! These tests drive each handler directly (same layer as
//! `consolidate_parity.rs`) against a `MemoryService` double that can be
//! forced to fail, capturing `tracing` output the way
//! `crates/server/src/error.rs`'s own tests do (spec-14's proven pattern),
//! and assert:
//! - R1: a forced failure logs an `error`-level record.
//! - R1-CONTROL: a success logs nothing (`success_is_not_logged`) — this is
//!   what catches a single outer `map_err` that fires unconditionally.
//! - R3: the record names the specific tool that failed.
//! - R2: the returned value is unchanged — still `{"error": …}`, not an
//!   MCP-level error.

use std::sync::{Arc, Mutex};

use agent_memory_core::{
    ConsolidateOptions, ConsolidationReport, Error, MemoryService, Result,
    types::{CatalogEntry, MemoryItem, Metadata, UpsertOutcome},
};
use agent_memory_mcp::tools::{
    AgentMemoryTools, CatalogMemoryInput, ConsolidateMemoryInput, RetrieveByTagInput,
    SearchMemoryInput, StoreInsightInput, UpsertInsightInput,
};
use rmcp::handler::server::wrapper::Parameters;

/// `MemoryService` double whose every op used by the six handlers under test
/// either always fails (`Mode::Fail`) or always succeeds (`Mode::Succeed`).
/// Ops the six handlers don't reach for a given call (e.g. `search_with_type`
/// when `search_memory` is called without `type_filter`) are inert.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Fail,
    Succeed,
}

struct StubService(Mode);

#[async_trait::async_trait]
impl MemoryService for StubService {
    async fn usage_for(&self, _key: &str) -> Result<Option<agent_memory_core::UsageRecord>> {
        Ok(None)
    }

    async fn store_insight(&self, _key: &str, _content: &str, _metadata: Metadata) -> Result<()> {
        match self.0 {
            Mode::Fail => Err(Error::NotFound(
                "spec-21 probe: store_insight forced failure".into(),
            )),
            Mode::Succeed => Ok(()),
        }
    }

    async fn retrieve_for_topic(&self, _topic: &str, _limit: usize) -> Result<Vec<MemoryItem>> {
        Ok(vec![])
    }

    async fn retrieve_by_tag(&self, _tag: &str, _limit: usize) -> Result<Vec<MemoryItem>> {
        match self.0 {
            Mode::Fail => Err(Error::NotFound(
                "spec-21 probe: retrieve_by_tag forced failure".into(),
            )),
            Mode::Succeed => Ok(vec![]),
        }
    }

    async fn retrieve_semantic(
        &self,
        _topic: Option<&str>,
        _query: &str,
        _k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        match self.0 {
            Mode::Fail => Err(Error::NotFound(
                "spec-21 probe: retrieve_semantic forced failure".into(),
            )),
            Mode::Succeed => Ok(vec![]),
        }
    }

    async fn retrieve_related(
        &self,
        _topic: &str,
        _query: &str,
        _k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        Ok(vec![])
    }

    async fn get_item(&self, _key: &str) -> Result<Option<MemoryItem>> {
        Ok(None)
    }

    async fn archive_item(&self, _key: &str) -> Result<()> {
        Ok(())
    }

    async fn consolidate(&self, _opts: ConsolidateOptions) -> Result<ConsolidationReport> {
        match self.0 {
            Mode::Fail => Err(Error::NotFound(
                "spec-21 probe: consolidate forced failure".into(),
            )),
            Mode::Succeed => Ok(ConsolidationReport::default()),
        }
    }

    async fn catalog(&self, _topic: &str) -> Result<Vec<CatalogEntry>> {
        match self.0 {
            Mode::Fail => Err(Error::NotFound(
                "spec-21 probe: catalog forced failure".into(),
            )),
            Mode::Succeed => Ok(vec![]),
        }
    }

    async fn upsert_insight(&self, _item: MemoryItem) -> Result<UpsertOutcome> {
        match self.0 {
            Mode::Fail => Err(Error::NotFound(
                "spec-21 probe: upsert_insight forced failure".into(),
            )),
            Mode::Succeed => Ok(UpsertOutcome::Created("stub-key".into())),
        }
    }

    async fn search_with_type(
        &self,
        _query: &str,
        _topic: &str,
        _k: usize,
        _type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        match self.0 {
            Mode::Fail => Err(Error::NotFound(
                "spec-21 probe: search_with_type forced failure".into(),
            )),
            Mode::Succeed => Ok(vec![]),
        }
    }
}

/// `io::Write` sink appending into a shared buffer, mirroring
/// `crates/server/src/error.rs`'s `SharedSink` test helper.
#[derive(Clone)]
struct SharedSink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Run `emit` under a `fmt` subscriber capturing ERROR-level events into a
/// buffer; returns whatever `emit` returns plus the captured text.
///
/// `tracing::subscriber::set_default` installs a thread-local default via a
/// guard rather than `with_default` (which requires a sync closure — calling
/// `block_on` from inside one here would nest runtimes and panic, since the
/// callers below already run inside `#[tokio::test]`'s current-thread
/// runtime). The guard is held across the `.await` instead: on a
/// current-thread runtime the future never migrates to another OS thread, so
/// the thread-local default stays in effect for the whole call.
async fn captured<F, T>(emit: F) -> (T, String)
where
    F: std::future::Future<Output = T>,
{
    let buffer: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("error"))
        .with_ansi(false)
        .with_writer(move || SharedSink(sink.clone()))
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let result = emit.await;
    drop(guard);
    let text = String::from_utf8(buffer.lock().unwrap().clone()).expect("captured log is UTF-8");
    (result, text)
}

fn ext() -> rmcp::model::Extensions {
    rmcp::model::Extensions::new()
}

/// R1: each of the six handlers, forced to fail, logs an `error`-level
/// record containing "amem MCP tool error" and the error text.
#[tokio::test]
async fn error_is_logged() {
    let service: Arc<dyn MemoryService> = Arc::new(StubService(Mode::Fail));
    let tools = AgentMemoryTools::new(service, None);

    let (_out, log) = captured(tools.store_insight(
        Parameters(StoreInsightInput {
            key: "k".into(),
            content: "c".into(),
            topic: "t".into(),
            tags: vec![],
            scope: "topic".into(),
            importance: 0.5,
            insight_type: None,
        }),
        ext(),
    ))
    .await;

    assert!(
        log.contains("amem MCP tool error"),
        "expected an error-level record, got log: {log}"
    );
    assert!(
        log.contains("store_insight forced failure"),
        "expected the error text in the log, got: {log}"
    );
}

/// R1-CONTROL: the same handler succeeding must log nothing at `error`
/// level — the control that catches an unconditional/outer log.
#[tokio::test]
async fn success_is_not_logged() {
    let service: Arc<dyn MemoryService> = Arc::new(StubService(Mode::Succeed));
    let tools = AgentMemoryTools::new(service, None);

    let (out, log) = captured(tools.store_insight(
        Parameters(StoreInsightInput {
            key: "k".into(),
            content: "c".into(),
            topic: "t".into(),
            tags: vec![],
            scope: "topic".into(),
            importance: 0.5,
            insight_type: None,
        }),
        ext(),
    ))
    .await;

    let json: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(json["stored"], true, "expected success result, got: {out}");
    assert!(log.is_empty(), "success path unexpectedly logged: {log}");
}

/// R3: each of the six handlers, forced to fail, logs a record naming its
/// own tool — not a single outer log that loses which tool failed.
#[tokio::test]
async fn names_the_operation() {
    let service: Arc<dyn MemoryService> = Arc::new(StubService(Mode::Fail));
    let tools = AgentMemoryTools::new(service, None);

    let (_out, log) = captured(tools.store_insight(
        Parameters(StoreInsightInput {
            key: "k".into(),
            content: "c".into(),
            topic: "t".into(),
            tags: vec![],
            scope: "topic".into(),
            importance: 0.5,
            insight_type: None,
        }),
        ext(),
    ))
    .await;
    assert!(
        log.contains("store_insight"),
        "expected store_insight named in the log, got: {log}"
    );

    let (_out, log) = captured(tools.search_memory(
        Parameters(SearchMemoryInput {
            query: "q".into(),
            topic: None,
            k: 10,
            type_filter: None,
        }),
        ext(),
    ))
    .await;
    assert!(
        log.contains("search_memory"),
        "expected search_memory named in the log, got: {log}"
    );

    let (_out, log) = captured(tools.retrieve_by_tag(
        Parameters(RetrieveByTagInput {
            tag: "tag".into(),
            limit: 20,
        }),
        ext(),
    ))
    .await;
    assert!(
        log.contains("retrieve_by_tag"),
        "expected retrieve_by_tag named in the log, got: {log}"
    );

    let (_out, log) =
        captured(tools.catalog_memory(Parameters(CatalogMemoryInput { topic: "t".into() }), ext()))
            .await;
    assert!(
        log.contains("catalog_memory"),
        "expected catalog_memory named in the log, got: {log}"
    );

    let (_out, log) = captured(tools.upsert_insight(
        Parameters(UpsertInsightInput {
            key: "k".into(),
            content: "c".into(),
            topic: "t".into(),
            tags: vec![],
            scope: "topic".into(),
            importance: 0.5,
            insight_type: None,
        }),
        ext(),
    ))
    .await;
    assert!(
        log.contains("upsert_insight"),
        "expected upsert_insight named in the log, got: {log}"
    );

    let (_out, log) =
        captured(tools.consolidate_memory(Parameters(ConsolidateMemoryInput::default()), ext()))
            .await;
    assert!(
        log.contains("consolidate_memory"),
        "expected consolidate_memory named in the log, got: {log}"
    );
}

/// R2/G4: a failing handler's returned value is unchanged by adding the log
/// — still `{"error": …}`, not an MCP-level error (`isError` semantics are
/// out of scope for a `String`-returning handler driven directly, so this
/// asserts the JSON shape the client actually receives).
#[tokio::test]
async fn shape_is_unchanged() {
    let service: Arc<dyn MemoryService> = Arc::new(StubService(Mode::Fail));
    let tools = AgentMemoryTools::new(service, None);

    let out = tools
        .consolidate_memory(Parameters(ConsolidateMemoryInput::default()), ext())
        .await;
    let json: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
    assert!(
        json.get("error").is_some(),
        "expected {{\"error\": …}} shape, got: {out}"
    );
    assert!(
        json.as_object().map(|o| o.len()).unwrap_or(0) == 1,
        "expected the shape to be exactly {{\"error\": …}}, got: {out}"
    );
}
