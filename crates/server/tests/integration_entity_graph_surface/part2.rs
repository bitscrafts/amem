use super::*;

/// OPS-022 / DEF-004: `GET /v1/graph/stats` reports the graph size and the coverage split (knowledge vs
/// telemetry). A `workspace/activity/...` item is telemetry and is not counted as knowledge coverage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graph_stats_reports_the_coverage_split() {
    let dir = fresh_dir("stats");
    seed_graph(&dir);
    let router = build_router(make_state(dir, true).await);
    for (key, body) in [
        (
            "workspace/activity/ledger/20261216/audit-probe",
            "telemetry row",
        ),
        ("workspace/decisions/audit-probe", "a knowledge decision"),
    ] {
        let req = Request::builder()
            .method("POST")
            .uri("/v1/memory/workspace/insights")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "key": key,
                    "content": body,
                    "scope": {"type": "global"}
                })
                .to_string(),
            ))
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert!(resp.status().is_success(), "store {key}");
    }
    let req = Request::builder()
        .method("GET")
        .uri("/v1/graph/stats")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let stats = body_json(resp).await;
    assert_eq!(stats["entities"], 2, "{stats}");
    assert_eq!(stats["relations"], 1, "{stats}");
    assert_eq!(stats["entities_with_items"], 2, "{stats}");
    assert_eq!(
        stats["items_covered"], 1,
        "item/pi is the only covered item: {stats}"
    );
    assert_eq!(stats["live_items"], 2, "{stats}");
    assert_eq!(
        stats["knowledge_items"], 1,
        "the telemetry row is not knowledge: {stats}"
    );
    assert_eq!(stats["telemetry_items"], 1, "{stats}");
}
