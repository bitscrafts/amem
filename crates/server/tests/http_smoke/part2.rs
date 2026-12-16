use super::*;

/// The one test in this file allowed to bind a real ephemeral port (per
/// `PLAN.md`'s testing strategy) — verifies that the router correctly serves
/// real HTTP traffic after binding to a port.  Port 0 lets the OS assign an
/// ephemeral port; `local_addr()` reveals which one was chosen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_bind_addr_and_port_from_env() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // No auth, no real data dir — just verifying bind behaviour.
    let state = make_state(None).await;
    let router = build_router(state);

    // Port 0 → OS picks an available ephemeral port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Serve in the background; abort when the test exits.
    let _server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    // Brief pause to let the server task start accepting connections.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    // Send a minimal HTTP/1.1 GET to /v1/health via raw TcpStream — no
    // reqwest dependency required.
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET /v1/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();

    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response_str = String::from_utf8_lossy(&response);

    assert!(
        response_str.starts_with("HTTP/1.1 200"),
        "expected 200 OK from GET /v1/health, got:\n{response_str}"
    );
}

/// NEED-014: the concept graph has a reader again — `GET /v1/memory/{topic}/related` expands the query's
/// concepts one hop in the co-occurrence graph and answers with the same response shape as search.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_related_route_answers_with_graph_expanded_results() {
    let state = make_state(None).await;
    for (key, content) in [
        (
            "rel-1",
            "scheduler pooling reduces allocation pressure on the worker",
        ),
        (
            "rel-2",
            "pooling buffers and scheduler queues in the runtime",
        ),
    ] {
        let router = build_router(state.clone());
        let body = serde_json::json!({
            "key": key,
            "content": content,
            "scope": {"type": "global"}
        });
        let req = Request::builder()
            .method("POST")
            .uri("/v1/memory/rel-topic/insights")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_string(&body).unwrap()))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert!(resp.status().is_success(), "store {key}");
    }

    // BM25 commits in a 500 ms window (COMMIT_WINDOW) and the vectors are still in the pre-calibration
    // buffer at 2 items (calibration_sample_size = 4). Poll the plain search until the commit is
    // visible instead of sleeping a fixed 700 ms: under the gate's parallel test load the commit
    // lagged past the fixed sleep and the related route answered empty (gate #50, 2026-12-16).
    let mut visible = false;
    for _ in 0..60 {
        let router = build_router(state.clone());
        let req = Request::builder()
            .method("GET")
            .uri("/v1/memory/rel-topic/search?q=scheduler%20pooling&k=5")
            .body(Body::empty())
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && v["results"]
                .as_array()
                .map(|a| a.iter().any(|r| r["key"] == "rel-1"))
                .unwrap_or(false)
        {
            visible = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(visible, "search never saw rel-1 (store/commit path broken)");
    let router = build_router(state.clone());
    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/rel-topic/related?q=scheduler%20pooling&k=5")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 200, "the related route exists and answers");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let results = response["results"].as_array().expect("results array");
    assert!(
        results.iter().any(|r| r["key"] == "rel-1"),
        "the related route returns the item the query names: {response}"
    );
}
