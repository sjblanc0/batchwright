#[allow(dead_code)]
mod common;

use std::time::Duration;

use common::{completion, TestServer};
use reqwest::{Client, StatusCode};
use serde_json::json;

fn client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn api_contract_metrics_and_disconnect() {
    let mut server = TestServer::start().await;
    let http = client();
    let base = server.base();

    server.wait_model_ready("alpha").await;
    server.wait_model_ready("slow-beta").await;

    let malformed = http
        .post(server.url("/v1/completions"))
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);

    let unknown_field = http
        .post(server.url("/v1/completions"))
        .json(&json!({
            "model": "alpha",
            "prompt": "hello",
            "max_tokens": 2,
            "bogus": true,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_field.status(), StatusCode::BAD_REQUEST);

    let unknown = completion(&http, base, "missing", "hello", 1, false).await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

    let zero = completion(&http, base, "alpha", "hello", 0, false).await;
    assert_eq!(zero.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let bad_top_p = http
        .post(server.url("/v1/completions"))
        .json(&json!({
            "model": "alpha",
            "prompt": "hello",
            "max_tokens": 2,
            "top_p": 2.0,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_top_p.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let too_many = completion(&http, base, "alpha", "hello", 99, false).await;
    assert_eq!(too_many.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let long_prompt = "x".repeat(130);
    let too_long = completion(&http, base, "alpha", &long_prompt, 4, false).await;
    assert_eq!(too_long.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let ok = completion(&http, base, "alpha", "integration-secret", 2, false).await;
    assert_eq!(ok.status(), StatusCode::OK);

    let metrics = http
        .get(server.url("/metrics"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics.contains("batchwright_requests_total{model=\"alpha\""));
    assert!(metrics.contains("batchwright_worker_ready{model=\"alpha\"} 1"));
    assert!(!metrics.contains("integration-secret"));

    let active = completion(&http, base, "slow-beta", "slow", 16, true).await;
    assert_eq!(active.status(), StatusCode::OK);
    drop(active);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let after = completion(&http, base, "slow-beta", "hello", 2, false).await;
    assert_eq!(after.status(), StatusCode::OK);

    let (code, stderr) = server.stop().await;

    assert_eq!(code, Some(0));
    assert!(!stderr.contains("integration-secret"));
}
