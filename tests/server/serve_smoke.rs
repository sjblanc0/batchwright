mod common;

use std::time::Duration;

use reqwest::StatusCode;
use serde_json::json;

use common::{completion, sse_data, TestServer};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_model_serial_smoke() {
    let mut server = TestServer::start().await;
    let client = server.client();
    let base = server.base();

    let health = client.get(server.url("/healthz")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);

    let initial_ready = client.get(server.url("/readyz")).send().await.unwrap();
    assert_eq!(initial_ready.status(), StatusCode::SERVICE_UNAVAILABLE);

    server.wait_model_ready("alpha").await;

    let models = client
        .get(server.url("/v1/models"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let alpha = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == "alpha")
        .unwrap();
    let slow = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == "slow-beta")
        .unwrap();
    assert_eq!(alpha["ready"], true);
    assert_eq!(slow["ready"], false);

    server.wait_model_ready("slow-beta").await;

    let alpha_body = completion(&client, base, "alpha", "hello", 3, false)
        .await
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(alpha_body["model"], "alpha");
    assert_eq!(alpha_body["choices"][0]["text"], "alpha:0alpha:1alpha:2");
    assert_eq!(alpha_body["choices"][0]["finish_reason"], "length");
    assert_eq!(alpha_body["usage"]["completion_tokens"], 3);

    let beta_body = completion(&client, base, "slow-beta", "hello", 2, false)
        .await
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(beta_body["choices"][0]["text"], "slow-beta:0slow-beta:1");

    for model in ["alpha", "slow-beta"] {
        let response = completion(&client, base, model, "hello", 3, true).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream"));

        let data = sse_data(response).await;
        assert!(data.iter().any(|item| item.contains(&format!("{model}:0"))));
        assert!(data
            .iter()
            .any(|item| item.contains("\"finish_reason\":\"length\"")));
        assert_eq!(data.last().map(String::as_str), Some("[DONE]"));
    }

    let unknown = completion(&client, base, "missing", "hello", 2, false).await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

    let missing = client
        .post(server.url("/v1/completions"))
        .json(&json!({"prompt": "hello", "max_tokens": 1}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);

    let active = completion(&client, base, "slow-beta", "slow", 16, true).await;
    assert_eq!(active.status(), StatusCode::OK);

    let waiting_client = client.clone();
    let waiting_base = base.to_string();
    let waiting = tokio::spawn(async move {
        completion(
            &waiting_client,
            &waiting_base,
            "slow-beta",
            "slow",
            2,
            false,
        )
        .await
        .status()
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let full = completion(&client, base, "slow-beta", "slow", 2, false).await;
    assert_eq!(full.status(), StatusCode::TOO_MANY_REQUESTS);
    let independent = completion(&client, base, "alpha", "hello", 2, false).await;
    assert_eq!(independent.status(), StatusCode::OK);
    assert_eq!(
        waiting.await.unwrap(),
        StatusCode::GATEWAY_TIMEOUT,
        "the queued request should time out independently"
    );

    drop(active);
    tokio::time::sleep(Duration::from_millis(500)).await;

    let crash = completion(&client, base, "alpha", "crash-secret", 4, false).await;
    assert_eq!(crash.status(), StatusCode::SERVICE_UNAVAILABLE);

    for _ in 0..30 {
        let ready = client
            .get(server.url("/readyz?model=alpha"))
            .send()
            .await
            .unwrap();
        if ready.status() == StatusCode::SERVICE_UNAVAILABLE {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let models = client
        .get(server.url("/v1/models"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let alpha = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == "alpha")
        .unwrap();
    let slow = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == "slow-beta")
        .unwrap();
    assert_eq!(alpha["ready"], false);
    assert_eq!(slow["ready"], true);
    let still_serving = completion(&client, base, "slow-beta", "hello", 2, false).await;
    assert_eq!(still_serving.status(), StatusCode::OK);

    let ready = client.get(server.url("/readyz")).send().await.unwrap();
    assert_eq!(ready.status(), StatusCode::OK);

    let slow_marker = server.marker_path("slow-beta");
    let (exit_code, stderr) = server.stop().await;
    assert_eq!(exit_code, Some(0), "server stderr: {stderr}");
    assert!(slow_marker.exists(), "remaining worker did not shut down");
    assert!(!stderr.contains("crash-secret"));
}
