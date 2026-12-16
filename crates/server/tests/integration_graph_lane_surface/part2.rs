use super::*;

/// N1: calling `graph-lane` with `hops=3` must not change what `search`
/// returns, exactly like the spec-24 hops=1 control above.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multihop_calling_graph_lane_with_hops3_never_changes_base_search_results() {
    let dir = fresh_dir("multihop-hops3-base-unchanged");
    seed_graph(&dir);
    let concrete = AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");
    concrete
        .store_insight("item/pi-a", "pi orchestrates agents via ollama", meta())
        .await
        .expect("store item/pi-a");
    concrete
        .store_insight("item/pi-b", "pi is a CLI tool", meta())
        .await
        .expect("store item/pi-b");
    concrete.flush().await.expect("flush for search visibility");
    let memory: Arc<dyn MemoryService> = Arc::new(concrete);

    let router = build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: true,
    });

    let search_req = || {
        Request::builder()
            .method("GET")
            .uri("/v1/memory/workspace/search?q=pi&k=10")
            .body(Body::empty())
            .unwrap()
    };

    let resp1 = router.clone().oneshot(search_req()).await.unwrap();
    assert!(resp1.status().is_success());
    let bytes1 = axum::body::to_bytes(resp1.into_body(), usize::MAX)
        .await
        .unwrap();
    let json1: serde_json::Value = serde_json::from_slice(&bytes1).unwrap();
    assert!(
        !json1["results"].as_array().unwrap().is_empty(),
        "search must return real results for this comparison to mean anything"
    );

    let lane_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-lane?q=pi&k=10&hops=3")
        .body(Body::empty())
        .unwrap();
    let lane_resp = router.clone().oneshot(lane_req).await.unwrap();
    assert_eq!(lane_resp.status(), StatusCode::OK);

    let resp2 = router.oneshot(search_req()).await.unwrap();
    assert!(resp2.status().is_success());
    let bytes2 = axum::body::to_bytes(resp2.into_body(), usize::MAX)
        .await
        .unwrap();

    assert_eq!(
        bytes1, bytes2,
        "search results must be byte-identical after calling graph-lane?hops=3"
    );
}

/// N1-CONTROL: an empty-subgraph query at `hops=3` yields an empty lane,
/// all-zero stats, and does not change `search` either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multihop_empty_subgraph_query_never_changes_base_search_results() {
    let dir = fresh_dir("multihop-empty-subgraph-base-unchanged");
    seed_graph(&dir);
    let concrete = AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");
    concrete
        .store_insight("item/pi-a", "pi orchestrates agents via ollama", meta())
        .await
        .expect("store item/pi-a");
    concrete
        .store_insight("item/pi-b", "pi is a CLI tool", meta())
        .await
        .expect("store item/pi-b");
    concrete.flush().await.expect("flush for search visibility");
    let memory: Arc<dyn MemoryService> = Arc::new(concrete);

    let router = build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: true,
    });

    let search_req = || {
        Request::builder()
            .method("GET")
            .uri("/v1/memory/workspace/search?q=pi&k=10")
            .body(Body::empty())
            .unwrap()
    };

    let resp1 = router.clone().oneshot(search_req()).await.unwrap();
    let bytes1 = axum::body::to_bytes(resp1.into_body(), usize::MAX)
        .await
        .unwrap();

    let lane_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-lane?q=zzzznotinthegraph&k=10&hops=3")
        .body(Body::empty())
        .unwrap();
    let lane_resp = router.clone().oneshot(lane_req).await.unwrap();
    assert_eq!(lane_resp.status(), StatusCode::OK);
    let lane_body = body_json(lane_resp).await;
    assert_eq!(lane_body["lane"], "empty");
    assert_eq!(lane_body["items"].as_array().unwrap().len(), 0);
    let stats = &lane_body["stats"];
    assert_eq!(stats["seeds"], 0, "{lane_body}");
    assert_eq!(stats["fanout_capped"], 0, "{lane_body}");
    assert_eq!(stats["frontier_capped"], 0, "{lane_body}");
    assert_eq!(stats["hub_items_skipped"], 0, "{lane_body}");
    assert_eq!(stats["candidates_capped"], 0, "{lane_body}");
    assert_eq!(stats["candidates_total"], 0, "{lane_body}");

    let resp2 = router.oneshot(search_req()).await.unwrap();
    let bytes2 = axum::body::to_bytes(resp2.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        bytes1, bytes2,
        "search results must be byte-identical after the empty-subgraph hops=3 control"
    );
}

/// R5: without `relations` the response is spec-26's plus empty/zero new
/// fields; with `relations=true` the relation-only item appears, labelled,
/// and `stats.relations` carries the counters.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relmatch_route_returns_relations_and_labels_only_when_asked() {
    let router = relation_router("relmatch-route").await;

    let off = get_json(
        &router,
        "/v1/memory/workspace/graph-lane?q=pi%20rollback%20cron&k=10",
    )
    .await;
    assert_eq!(off["relations"], serde_json::json!([]), "{off}");
    let off_items = off["items"].as_array().unwrap();
    assert!(!off_items.is_empty(), "the entity lane must still answer");
    for item in off_items {
        assert_eq!(item["via_relations"], serde_json::json!([]), "{item}");
        assert_eq!(item["relation_count"], 0, "{item}");
    }
    assert!(
        !off_items.iter().any(|i| i["key"] == "item/rel-r"),
        "no entity reaches item/rel-r: {off}"
    );
    assert_eq!(off["stats"]["relations"]["relations_matched"], 0, "{off}");

    let on = get_json(
        &router,
        "/v1/memory/workspace/graph-lane?q=pi%20rollback%20cron&k=10&relations=true",
    )
    .await;
    let relations = on["relations"].as_array().unwrap();
    assert!(!relations.is_empty(), "{on}");
    assert!(
        relations[0].get("strength").is_none(),
        "strength must not be emitted: {on}"
    );
    assert_eq!(relations[0]["evidence_items"], 1, "{on}");
    let r = on["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["key"] == "item/rel-r")
        .unwrap_or_else(|| panic!("item/rel-r must surface via its relation: {on}"));
    assert_eq!(r["relation_count"], 1, "{r}");
    assert!(
        r["via_relations"][0].as_str().unwrap().contains("rollback"),
        "{r}"
    );
    assert_eq!(r["matched_entities"], serde_json::json!([]), "{r}");
    let stats = &on["stats"]["relations"];
    for field in [
        "terms",
        "common_terms_ignored",
        "relations_matched",
        "relations_capped",
        "zero_evidence_skipped",
        "no_live_evidence",
    ] {
        assert!(stats.get(field).is_some(), "stats.relations.{field}: {on}");
    }
    // Every entity-lane candidate survives.
    for item in off_items {
        assert!(
            on["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["key"] == item["key"]),
            "entity candidate {} lost when relations on: {on}",
            item["key"]
        );
    }
}

/// R3-STORE: a matched relation whose only item key was never stored is
/// dropped from `relations` and counted, not returned with no evidence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relmatch_relation_with_no_live_items_is_dropped_and_counted() {
    let router = relation_router("relmatch-no-live").await;
    let body = get_json(
        &router,
        "/v1/memory/workspace/graph-lane?q=ghost%20migration&k=10&relations=true",
    )
    .await;
    assert_eq!(body["relations"], serde_json::json!([]), "{body}");
    assert_eq!(body["stats"]["relations"]["no_live_evidence"], 1, "{body}");
    assert_eq!(body["stats"]["relations"]["relations_matched"], 1, "{body}");
    assert_eq!(body["lane"], "empty", "{body}");
}

/// N1: relations on (with hops=3) must not change what `search` returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relmatch_relations_on_never_changes_base_search_results() {
    let router = relation_router("relmatch-base-unchanged").await;
    let search = "/v1/memory/workspace/search?q=pi&k=10";
    let before = get_bytes(&router, search).await;
    assert!(
        !serde_json::from_slice::<serde_json::Value>(&before).unwrap()["results"]
            .as_array()
            .unwrap()
            .is_empty(),
        "search must return real results for this comparison to mean anything"
    );
    let lane = get_json(
        &router,
        "/v1/memory/workspace/graph-lane?q=pi&relations=true&hops=3",
    )
    .await;
    assert_eq!(lane["lane"], "ok", "{lane}");
    let after = get_bytes(&router, search).await;
    assert_eq!(
        before, after,
        "search must be byte-identical around the lane"
    );
}

/// N1-CONTROL: a relations query that matches nothing is an empty lane and
/// still leaves `search` untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relmatch_unmatched_relations_query_never_changes_base_search_results() {
    let router = relation_router("relmatch-unmatched").await;
    let search = "/v1/memory/workspace/search?q=pi&k=10";
    let before = get_bytes(&router, search).await;
    let lane = get_json(
        &router,
        "/v1/memory/workspace/graph-lane?q=zzzz%20qqqq&relations=true",
    )
    .await;
    assert_eq!(lane["lane"], "empty", "{lane}");
    assert_eq!(lane["relations"], serde_json::json!([]), "{lane}");
    let after = get_bytes(&router, search).await;
    assert!(!before.is_empty());
    assert_eq!(before, after);
}
