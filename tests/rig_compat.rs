//! Integration tests: verify Rig (OpenAI provider) works through the proxy.
//!
//! Spins up:
//!   1. A mock "Bedrock" server that returns canned OpenAI-format responses
//!   2. The real proxy server pointed at the mock
//!   3. A Rig client pointed at the proxy
//!
//! No real AWS credentials or DB needed.

use axum::{Json, Router, routing::post};
use inference_proxy_server::{AppState, routes};
use rig::client::CompletionClient;
use rig::completion::{Chat, Prompt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

// ── Helpers ──────────────────────────────────────────────────────────

/// Canned OpenAI chat completion response.
fn mock_completion_response(model: &str, content: &str) -> Value {
    json!({
        "id": "chatcmpl-mock-001",
        "object": "chat.completion",
        "created": 1700000000,
        "model": model,
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": content
            },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 10,
            "completion_tokens": 20,
            "total_tokens": 30
        }
    })
}

/// Bind listener, spawn server, return base URL.
async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

/// Start mock Bedrock that echoes model from request and returns canned response.
async fn start_mock_bedrock() -> String {
    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            let model = body["model"].as_str().unwrap_or("unknown-model");
            Json(mock_completion_response(model, "Hello from mock Bedrock!"))
        }),
    );
    serve(app).await
}

/// Start the proxy server pointed at mock Bedrock. No DB, no auth.
async fn start_proxy(bedrock_url: &str) -> String {
    let state = Arc::new(AppState {
        db: None,
        admin_key: String::new(),
        aws_region: "us-east-1".into(),
        bedrock_bearer_token: "mock-token".into(),
        bedrock_endpoint: bedrock_url.into(),
        default_model_id: "default-test-model".into(),
        http_client: reqwest::Client::new(),
    });

    let app = Router::new()
        .nest("/v1", routes::inference_routes(state.clone()))
        .with_state(state);

    serve(app).await
}

/// Build a Rig CompletionsClient pointing at proxy.
fn rig_client(proxy_url: &str) -> rig::providers::openai::CompletionsClient {
    rig::providers::openai::CompletionsClient::builder()
        .api_key("test-key")
        .base_url(&format!("{proxy_url}/v1"))
        .build()
        .expect("build rig client")
}

// ── Tests ────────────────────────────────────────────────────────────

/// Basic: Rig agent can send a prompt and get a response through the proxy.
#[tokio::test]
async fn rig_basic_completion() {
    let bedrock = start_mock_bedrock().await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("test-model-1").build();

    let resp = agent
        .prompt("Say hello")
        .await
        .expect("completion should succeed");

    assert!(
        resp.contains("Hello from mock Bedrock"),
        "unexpected response: {resp}"
    );
}

/// Model passthrough: the model ID Rig sends arrives at Bedrock unchanged.
#[tokio::test]
async fn rig_model_passthrough() {
    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            let model = body["model"].as_str().unwrap_or("missing");
            Json(mock_completion_response(model, &format!("model={model}")))
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("openai.gpt-oss-20b-1:0").build();

    let resp = agent.prompt("test").await.unwrap();

    assert!(
        resp.contains("model=openai.gpt-oss-20b-1:0"),
        "model not passed through: {resp}"
    );
}

/// Proxy should NOT override model when Rig explicitly sends one.
#[tokio::test]
async fn rig_default_model_not_overridden() {
    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            let model = body["model"].as_str().unwrap_or("missing");
            Json(mock_completion_response(model, &format!("model={model}")))
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("my-custom-model").build();
    let resp = agent.prompt("hi").await.unwrap();

    assert!(
        resp.contains("model=my-custom-model"),
        "default model wrongly overrode explicit model: {resp}"
    );
}

/// Rig agent with preamble sends system message correctly through proxy.
#[tokio::test]
async fn rig_agent_with_system_message() {
    use std::sync::Mutex;

    let captured: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let captured_clone = captured.clone();

    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let captured = captured_clone.clone();
            async move {
                *captured.lock().unwrap() = Some(body.clone());
                let model = body["model"].as_str().unwrap_or("test");
                Json(mock_completion_response(model, "preamble received"))
            }
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client
        .agent("test-model")
        .preamble("You are a helpful pirate assistant.")
        .build();

    let resp = agent.prompt("Ahoy!").await.expect("agent prompt failed");
    assert!(resp.contains("preamble received"));

    let body = captured.lock().unwrap().clone().unwrap();
    let messages = body["messages"].as_array().expect("messages should be array");

    let has_system = messages
        .iter()
        .any(|m| m["role"] == "system" || m["role"] == "developer");
    assert!(has_system, "system/developer message missing: {messages:?}");
}

/// When Bedrock returns an error, Rig gets a meaningful error.
#[tokio::test]
async fn rig_handles_upstream_error() {
    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(|| async {
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "error": {
                        "message": "model not found",
                        "type": "invalid_request_error"
                    }
                })),
            )
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("bad-model").build();
    let result = agent.prompt("test").await;

    assert!(result.is_err(), "should error on upstream 500");
}

/// Multiple sequential prompts work through proxy.
#[tokio::test]
async fn rig_multi_turn_chat() {
    let call_count: Arc<Mutex<u32>> = Arc::new(Mutex::new(0));
    let call_count_clone = call_count.clone();

    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let call_count = call_count_clone.clone();
            async move {
                let mut count = call_count.lock().unwrap();
                *count += 1;
                let n = *count;
                let model = body["model"].as_str().unwrap_or("test");
                Json(mock_completion_response(model, &format!("response #{n}")))
            }
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("test-model").build();

    let resp1 = agent.prompt("Hello").await.unwrap();
    assert!(resp1.contains("response #1"), "got: {resp1}");

    let resp2 = agent.prompt("Follow up").await.unwrap();
    assert!(resp2.contains("response #2"), "got: {resp2}");
}

// ── Edge cases ───────────────────────────────────────────────────────

/// Mock bedrock that captures request body for inspection.
fn capturing_mock() -> (Router, Arc<Mutex<Vec<Value>>>) {
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = captured.clone();

    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let captured = captured_clone.clone();
            async move {
                let model = body["model"].as_str().unwrap_or("test").to_string();
                captured.lock().unwrap().push(body);
                Json(mock_completion_response(&model, "ok"))
            }
        }),
    );
    (app, captured)
}

/// Tool calls: Rig agent with tools sends tool definitions, proxy must pass
/// them through and return tool_calls in the response correctly.
#[tokio::test]
async fn rig_tool_call_roundtrip() {
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = captured.clone();
    let call_count: Arc<Mutex<u32>> = Arc::new(Mutex::new(0));
    let call_count_clone = call_count.clone();

    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let captured = captured_clone.clone();
            let call_count = call_count_clone.clone();
            async move {
                captured.lock().unwrap().push(body.clone());
                let mut count = call_count.lock().unwrap();
                *count += 1;
                let model = body["model"].as_str().unwrap_or("test");

                if *count == 1 {
                    // First call: return a tool call
                    Json(json!({
                        "id": "chatcmpl-tool-001",
                        "object": "chat.completion",
                        "created": 1700000000,
                        "model": model,
                        "choices": [{
                            "index": 0,
                            "message": {
                                "role": "assistant",
                                "content": null,
                                "tool_calls": [{
                                    "id": "call_abc123",
                                    "type": "function",
                                    "function": {
                                        "name": "get_weather",
                                        "arguments": "{\"location\":\"Seattle\"}"
                                    }
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": { "prompt_tokens": 15, "completion_tokens": 10, "total_tokens": 25 }
                    }))
                } else {
                    // Second call: return final answer after tool result
                    Json(mock_completion_response(model, "Weather in Seattle: 55F"))
                }
            }
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    #[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
    struct WeatherArgs {
        location: String,
    }

    #[derive(Debug, thiserror::Error)]
    #[error("weather error")]
    struct WeatherError;

    use rig::tool::Tool;

    #[derive(Debug)]
    struct GetWeather;
    impl Tool for GetWeather {
        const NAME: &'static str = "get_weather";

        type Args = WeatherArgs;
        type Output = String;
        type Error = WeatherError;

        async fn definition(&self, _prompt: String) -> rig::completion::ToolDefinition {
            rig::completion::ToolDefinition {
                name: "get_weather".into(),
                description: "Get weather for a location".into(),
                parameters: serde_json::to_value(schemars::schema_for!(WeatherArgs)).unwrap(),
            }
        }

        async fn call(&self, args: Self::Args) -> Result<Self::Output, Self::Error> {
            Ok(format!("Weather in {}: 55F", args.location))
        }
    }

    let agent = client
        .agent("test-model")
        .tool(GetWeather)
        .build();

    let resp = agent.prompt("What's the weather in Seattle?").await.unwrap();
    assert!(resp.contains("Weather in Seattle"), "got: {resp}");

    // Verify first request had tools definition
    let requests = captured.lock().unwrap();
    assert!(requests.len() >= 2, "expected at least 2 requests (tool call + result), got {}", requests.len());

    let first_req = &requests[0];
    assert!(
        first_req.get("tools").is_some(),
        "first request missing tools: {first_req}"
    );

    // Second request should contain tool result message
    let second_req = &requests[1];
    let messages = second_req["messages"].as_array().unwrap();
    let has_tool_msg = messages.iter().any(|m| m["role"] == "tool");
    assert!(has_tool_msg, "second request missing tool result: {messages:?}");
}

/// Chat with history: Rig Chat trait sends prior messages through proxy.
#[tokio::test]
async fn rig_chat_with_history() {
    let (app, captured) = capturing_mock();
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("test-model").build();

    use rig::message::Message;
    let history = vec![
        Message::user("What is 2+2?"),
        Message::assistant("4"),
    ];

    let _resp = agent.chat("And what is 3+3?", history).await.unwrap();

    let requests = captured.lock().unwrap();
    let messages = requests[0]["messages"].as_array().unwrap();

    // Should have at least 3 messages: history (2) + current prompt (1)
    assert!(
        messages.len() >= 3,
        "expected >=3 messages, got {}: {messages:?}",
        messages.len()
    );
}

/// Temperature / max_tokens: Rig additional_params pass through proxy unchanged.
#[tokio::test]
async fn rig_additional_params_passthrough() {
    let (app, captured) = capturing_mock();
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client
        .agent("test-model")
        .temperature(0.7)
        .max_tokens(100)
        .additional_params(json!({"top_p": 0.9, "frequency_penalty": 0.5}))
        .build();

    let _resp = agent.prompt("test").await.unwrap();

    let requests = captured.lock().unwrap();
    let req = &requests[0];

    // temperature and max_tokens are top-level fields Rig sends
    assert_eq!(req["temperature"], json!(0.7), "temperature not passed through");
    assert_eq!(req["max_tokens"], json!(100), "max_tokens not passed through");
    // additional_params get flattened into the request
    assert_eq!(req["top_p"], json!(0.9), "top_p not passed through");
    assert_eq!(req["frequency_penalty"], json!(0.5), "frequency_penalty not passed through");
}

/// Large payload: body near the 1MB limit should work.
#[tokio::test]
async fn rig_large_context_window() {
    let bedrock = start_mock_bedrock().await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    // ~500KB of text in the prompt — well under 1MB limit but exercises large body path
    let big_text = "x".repeat(500_000);
    let agent = client.agent("test-model").build();

    let resp = agent.prompt(&big_text).await;
    assert!(resp.is_ok(), "large payload should work: {resp:?}");
}

/// Body over 1MB limit should fail gracefully (proxy rejects at 1MB).
#[tokio::test]
async fn rig_body_too_large() {
    let bedrock = start_mock_bedrock().await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    // ~1.5MB of text — exceeds proxy's 1MB body limit
    let huge_text = "x".repeat(1_500_000);
    let agent = client.agent("test-model").build();

    let resp = agent.prompt(&huge_text).await;
    assert!(resp.is_err(), "should reject body over 1MB");
}

/// Empty choices array: Bedrock returns 200 with no choices.
/// Rig should get an error, not panic.
#[tokio::test]
async fn rig_empty_choices() {
    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            let model = body["model"].as_str().unwrap_or("test");
            Json(json!({
                "id": "chatcmpl-empty",
                "object": "chat.completion",
                "created": 1700000000,
                "model": model,
                "choices": [],
                "usage": { "prompt_tokens": 5, "completion_tokens": 0, "total_tokens": 5 }
            }))
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("test-model").build();
    let result = agent.prompt("test").await;

    // Rig should return error ("Response contained no choices"), not panic
    assert!(result.is_err(), "empty choices should be an error");
}

/// 429 rate limit: proxy should forward the status so Rig sees an error.
#[tokio::test]
async fn rig_rate_limit_429() {
    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(|| async {
            (
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": {
                        "message": "Rate limit exceeded",
                        "type": "rate_limit_error"
                    }
                })),
            )
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("test-model").build();
    let result = agent.prompt("test").await;

    assert!(result.is_err(), "429 should propagate as error");
}

/// Bedrock returns non-JSON (e.g., HTML error page). Proxy should not panic.
#[tokio::test]
async fn rig_non_json_upstream_response() {
    let app = Router::new().route(
        "/openai/v1/chat/completions",
        post(|| async {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::response::Html("<html>502 Bad Gateway</html>"),
            )
        }),
    );
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("test-model").build();
    let result = agent.prompt("test").await;

    assert!(result.is_err(), "non-JSON upstream should be an error, not panic");
}

/// Concurrent requests: multiple Rig agents hitting proxy simultaneously.
#[tokio::test]
async fn rig_concurrent_requests() {
    let bedrock = start_mock_bedrock().await;
    let proxy = start_proxy(&bedrock).await;

    let mut handles = Vec::new();
    for i in 0..10 {
        let proxy = proxy.clone();
        handles.push(tokio::spawn(async move {
            let client = rig_client(&proxy);
            let agent = client.agent(&format!("model-{i}")).build();
            agent.prompt("concurrent test").await
        }));
    }

    let mut ok_count = 0;
    for handle in handles {
        if handle.await.unwrap().is_ok() {
            ok_count += 1;
        }
    }
    assert_eq!(ok_count, 10, "all concurrent requests should succeed");
}

/// Responses API client (Rig default) will fail because proxy only has /chat/completions.
/// This documents the known incompatibility.
#[tokio::test]
async fn rig_responses_api_incompatible() {
    let bedrock = start_mock_bedrock().await;
    let proxy = start_proxy(&bedrock).await;

    // Default Client uses Responses API (/responses endpoint), not Chat Completions
    let client = rig::providers::openai::Client::builder()
        .api_key("test-key")
        .base_url(&format!("{proxy}/v1"))
        .build()
        .expect("build rig client");

    let agent = client.agent("test-model").build();
    let result = agent.prompt("test").await;

    // Should fail — proxy doesn't serve /responses
    assert!(
        result.is_err(),
        "Responses API should fail (proxy only serves /chat/completions)"
    );
}

/// Unicode / emoji in messages pass through correctly.
#[tokio::test]
async fn rig_unicode_passthrough() {
    let (app, captured) = capturing_mock();
    let bedrock = serve(app).await;
    let proxy = start_proxy(&bedrock).await;
    let client = rig_client(&proxy);

    let agent = client.agent("test-model").build();
    let unicode_prompt = "こんにちは世界 🌍 Ñoño café ñ 数学 ∑∫∂ 🦀";
    let _resp = agent.prompt(unicode_prompt).await.unwrap();

    let requests = captured.lock().unwrap();
    let messages = requests[0]["messages"].as_array().unwrap();
    let user_msg = messages.iter().find(|m| m["role"] == "user").unwrap();
    let content = user_msg["content"].as_str().unwrap();
    assert!(
        content.contains("こんにちは世界") && content.contains("🦀"),
        "unicode mangled: {content}"
    );
}
