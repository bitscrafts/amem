//! The entity-graph READER: turn a text query into graph context.
//!
//! This is where the graph finally does something for a query instead of merely
//! existing. It is the third and last piece of the loop:
//!
//! ```text
//!   extract  ->  store  ->  READ        (extract + store are done)
//!                             |
//!                             +-- query text
//!                                 -> match entities by name/description
//!                                 -> one hop over typed relations
//!                                 -> return DESCRIPTIONS as context
//! ```
//!
//! ## Why this shape, and not the lexical lane's shape
//!
//! The lexical co-occurrence lane appended expansion terms to the BM25 query and
//! failed its harm gate: 29 items gained, 286 lost (ratio 0.10, bar >= 2). It
//! displaced ten hits it had already found for every one it recovered, because
//! adding co-occurring terms makes the query match OTHER items harder than the
//! target.
//!
//! This reader NEVER touches the query. It produces separate CONTEXT — typed
//! entities with their descriptions, and the relations between them — which a
//! caller adds alongside the retrieved items. Adding context cannot displace a
//! retrieval hit, because it does not participate in ranking at all. That is the
//! structural difference, not a tuning difference.
//!
//! ## What matching looks like
//!
//! Matching is lexical over entity names and descriptions, deliberately simple
//! and inspectable: a query term matches an entity when the term appears in the
//! entity's normalised name or in its description. Scoring is
//! (name match, then description match, then the entity's own connectivity), so
//! a query naming a hub ranks it above a passing mention.
//!
//! Nothing here is wired into a production query path: the module is behind the
//! `entity-graph` feature and exposes a pure function.

include!("entity_reader_parts/part01.rs");
include!("entity_reader_parts/part02.rs");
