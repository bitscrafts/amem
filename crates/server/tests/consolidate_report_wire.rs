//! spec-02 R6 — every `ConsolidationReport` counter must reach the REST wire.
//!
//! MCP (`tools.rs`) serialises the core report directly, so every core field
//! is already on the MCP wire. The REST surface goes through a hand-mirrored
//! DTO instead, and a field the mirror forgets vanishes from `GET`-style
//! consumers — and from the cron summary line, whose `if v is not None`
//! filter silently drops absent keys. `conflict_candidates_overflow`
//! (register C37) was exactly that: counted in the core report, never
//! exposed over REST.
//!
//! opus re-review finding #5: a single-field assertion only protects the field
//! it names, so the NEXT counter added to the core report drifts unnoticed.
//! The parity test below compares the whole KEY SET, which is what the defect
//! class actually needs.

use agent_memory_core::ConsolidationReport;
use agent_memory_server::routes::consolidate::ConsolidationReportDto;

/// Core report keys deliberately absent from the REST DTO.
///
/// Keep this list empty unless there is a documented reason. Every entry is a
/// counter a REST consumer cannot see.
///
/// spec-08 Part A landed `eviction` and `condensations_excluded` on
/// `ConsolidationReport`, but the spec's own "Split" explicitly defers the
/// REST DTO surface to Part B (R13) — Part A is "no deploy, no evidence"
/// mechanism/protection/wiring only. Both fields are `#[serde(default)]` on
/// the core struct and `evict_archived` stays off by default, so nothing is
/// silently lost today: a REST consumer just cannot see them yet. Remove
/// these two entries when R13 lands `ConsolidationReportDto`'s `eviction` /
/// `condensations_excluded` fields.
const INTENTIONALLY_DROPPED: &[&str] = &["eviction", "condensations_excluded"];

fn keys_of(v: &serde_json::Value) -> Vec<String> {
    let mut k: Vec<String> = v
        .as_object()
        .expect("report must serialise to an object")
        .keys()
        .cloned()
        .collect();
    k.sort();
    k
}

/// R6 (spec-02) + opus re-review finding #5: the REST DTO mirrors EVERY core
/// counter. A key added to `ConsolidationReport` and forgotten in the DTO
/// fails this test by name.
#[test]
fn rest_dto_mirrors_every_core_report_counter() {
    let core =
        serde_json::to_value(ConsolidationReport::default()).expect("core report must serialise");
    let dto = serde_json::to_value(ConsolidationReportDto::from(ConsolidationReport::default()))
        .expect("report DTO must serialise");

    let mut core_keys = keys_of(&core);
    let dto_keys = keys_of(&dto);

    for drop_key in INTENTIONALLY_DROPPED {
        core_keys.retain(|k| k != drop_key);
    }

    let missing: Vec<&String> = core_keys.iter().filter(|k| !dto_keys.contains(k)).collect();
    let extra: Vec<&String> = dto_keys.iter().filter(|k| !core_keys.contains(k)).collect();

    assert!(
        missing.is_empty(),
        "these core counters never reach the REST wire (add them to the DTO, \
         or list them in INTENTIONALLY_DROPPED with a reason): {missing:?}"
    );
    assert!(
        extra.is_empty(),
        "the REST DTO exposes keys with no core counterpart: {extra:?}"
    );
}

/// R6 (spec-02): `conflict_candidates_overflow` specifically is on the wire and
/// non-null — the register-C37 defect was a silent O(n^2) flood.
#[test]
fn overflow_counter_is_on_the_wire() {
    let dto = ConsolidationReportDto::from(ConsolidationReport::default());
    let json = serde_json::to_value(&dto).expect("report DTO must serialise");
    let overflow = json
        .get("conflict_candidates_overflow")
        .and_then(|v| v.as_u64())
        .expect("conflict_candidates_overflow must be present on the wire");
    assert_eq!(
        overflow, 0,
        "a default report has no overflow, but the key must still be present: {json}"
    );
}
