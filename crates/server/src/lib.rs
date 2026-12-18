//! Library surface for `agent-memory-server`.
//!
//! This crate is compiled both as a binary (`src/main.rs`) and as a
//! library (this file), purely so `tests/http_smoke.rs` — an integration
//! test crate, which can only see `pub` items re-exported from a library
//! target — can construct [`state::AppState`] and drive [`routes::build_router`]'s
//! `axum::Router` in-process via `tower::ServiceExt::oneshot`, per
//! `PLAN.md`'s "Testing Strategy" section. `main.rs` is a thin wiring
//! layer around this library; it holds no logic of its own.
//!
//! See the workspace-root `PLAN.md` ("REST API" section) and
//! `ARCHITECTURE.md` (§1, process topology) for the authoritative spec
//! this crate implements.

pub mod auth;
#[cfg(feature = "code-index")]
pub mod code_cli;
pub mod config;
pub mod config_file;
#[cfg(feature = "entity-graph")]
pub mod entity_graph_cli;
pub mod error;
#[cfg(feature = "entity-graph")]
pub mod graph_cli;
pub mod identity;
pub mod job;
pub mod logging;
pub mod metrics;
pub mod metrics_append;
pub mod metrics_backfill;
pub mod routes;
pub mod state;
pub mod store_cli;
