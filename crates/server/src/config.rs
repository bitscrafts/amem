//! CLI/environment configuration for the `amem` binary, parsed via
//! `clap::Parser`.
//!
//! Every field can also be set via the corresponding environment variable
//! (`clap`'s `env` feature, already enabled on the workspace `clap`
//! dependency) — variable names match `PLAN.md`'s "REST API" section
//! exactly. This is pure `clap`-derive plumbing with no algorithmic
//! content, so — unlike the rest of this crate — it is a real (non-`todo!()`)
//! implementation.

include!("config_parts/part01.rs");
include!("config_parts/part02.rs");
