/// Forward an OpenAI-compatible chat completion request to Bedrock's
/// OpenAI-compatible endpoint using bearer token auth.
pub async fn chat_completions(
    client: &reqwest::Client,
    region: &str,
    bearer_token: &str,
    body: &serde_json::Value,
) -> Result<(reqwest::StatusCode, serde_json::Value), BedrockError> {
    let url = format!(
        "https://bedrock-runtime.{region}.amazonaws.com/openai/v1/chat/completions"
    );

    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {bearer_token}"))
        .json(body)
        .send()
        .await
        .map_err(|e| BedrockError::Network(e.to_string()))?;

    let status = resp.status();
    let resp_body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| BedrockError::Network(e.to_string()))?;

    Ok((status, resp_body))
}

#[derive(Debug)]
pub enum BedrockError {
    Network(String),
}

impl std::fmt::Display for BedrockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(e) => write!(f, "network error: {e}"),
        }
    }
}
