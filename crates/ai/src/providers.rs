use async_trait::async_trait;
use nightly_observability::redact_secrets;
use reqwest::Client;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AiError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum ChatMessage {
    User {
        content: String,
    },
    Assistant {
        content: Option<String>,
        tool_calls: Vec<ToolCallRequest>,
    },
    ToolResult {
        call_id: String,
        tool_name: String,
        content: String,
    },
}

#[derive(Debug, Clone)]
pub struct ModelTurn {
    pub provider: String,
    pub model: String,
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCallRequest>,
}

#[derive(Debug, Clone)]
pub struct ProviderStatus {
    pub id: String,
    pub label: String,
    pub model: String,
    pub local: bool,
    pub configured: bool,
}

#[async_trait]
pub trait ModelProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn label(&self) -> &'static str;
    fn model(&self) -> &str;
    fn is_local(&self) -> bool;
    fn is_configured(&self) -> bool;

    async fn complete_with_tools(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<ModelTurn, AiError>;
}

#[derive(Debug, Clone)]
pub struct AiProvidersConfig {
    pub routing_mode: String,
    pub ollama_base_url: String,
    pub ollama_model: String,
    pub gemini_api_key: Option<SecretString>,
    pub gemini_model: String,
    pub openai_api_key: Option<SecretString>,
    pub openai_base_url: String,
    pub openai_model: String,
    pub anthropic_api_key: Option<SecretString>,
    pub anthropic_model: String,
}

pub struct GeminiProvider {
    http: Client,
    api_key: Option<SecretString>,
    model: String,
}

impl GeminiProvider {
    pub fn new(http: Client, api_key: Option<SecretString>, model: String) -> Self {
        Self {
            http,
            api_key,
            model,
        }
    }
}

fn sanitize_gemini_json_schema(schema: &Value) -> Value {
    let mut cleaned = schema.clone();
    if let Some(obj) = cleaned.as_object_mut() {
        obj.remove("$schema");
    }
    cleaned
}

fn sanitize_openai_parameters_schema(raw: &Value) -> Value {
    let mut cleaned = raw.clone();
    if let Some(obj) = cleaned.as_object_mut() {
        obj.remove("$schema");
        let is_object = obj
            .get("type")
            .and_then(|v| v.as_str())
            .is_some_and(|t| t == "object");
        if is_object && !obj.contains_key("properties") {
            obj.insert("properties".to_string(), serde_json::json!({}));
        }
    }
    cleaned
}

fn build_gemini_request_body(
    system_prompt: &str,
    messages: &[ChatMessage],
    tools: &[ToolDefinition],
) -> Value {
    let mut contents: Vec<Value> = Vec::new();
    let mut pending_tool_parts: Vec<Value> = Vec::new();

    for m in messages {
        match m {
            ChatMessage::ToolResult {
                tool_name, content, ..
            } => {
                pending_tool_parts.push(serde_json::json!({
                    "functionResponse": {
                        "name": tool_name,
                        "response": { "observed_data": redact_secrets(content) }
                    }
                }));
            }
            other => {
                if !pending_tool_parts.is_empty() {
                    contents.push(serde_json::json!({
                        "role": "user",
                        "parts": std::mem::take(&mut pending_tool_parts),
                    }));
                }
                match other {
                    ChatMessage::User { content } => contents.push(serde_json::json!({
                        "role": "user",
                        "parts": [{ "text": redact_secrets(content) }]
                    })),
                    ChatMessage::Assistant {
                        content,
                        tool_calls,
                    } => {
                        let mut parts = Vec::new();
                        if let Some(txt) = content {
                            parts.push(serde_json::json!({ "text": redact_secrets(txt) }));
                        }
                        for tc in tool_calls {
                            let mut part = serde_json::json!({
                                "functionCall": { "name": tc.name, "args": tc.arguments }
                            });
                            if let Some(sig) = &tc.thought_signature {
                                part["thoughtSignature"] = Value::String(sig.clone());
                            }
                            parts.push(part);
                        }
                        contents.push(serde_json::json!({ "role": "model", "parts": parts }));
                    }
                    ChatMessage::ToolResult { .. } => unreachable!(),
                }
            }
        }
    }

    if !pending_tool_parts.is_empty() {
        contents.push(serde_json::json!({
            "role": "user",
            "parts": pending_tool_parts,
        }));
    }

    let declarations: Vec<Value> = tools
        .iter()
        .map(|t| {
            serde_json::json!({
                "name": t.name,
                "description": t.description,
                "parametersJsonSchema": sanitize_gemini_json_schema(&t.parameters_schema),
            })
        })
        .collect();

    serde_json::json!({
        "system_instruction": { "parts": [{ "text": system_prompt }] },
        "contents": contents,
        "tools": [{ "function_declarations": declarations }],
    })
}

#[async_trait]
impl ModelProvider for GeminiProvider {
    fn id(&self) -> &'static str {
        "gemini"
    }
    fn label(&self) -> &'static str {
        "Google Gemini"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn is_local(&self) -> bool {
        false
    }
    fn is_configured(&self) -> bool {
        self.api_key
            .as_ref()
            .map(|k| !k.expose_secret().trim().is_empty())
            .unwrap_or(false)
    }

    async fn complete_with_tools(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<ModelTurn, AiError> {
        let key = self
            .api_key
            .as_ref()
            .map(|k| k.expose_secret())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AiError::ProviderUnconfigured("gemini".to_string()))?;

        let body = build_gemini_request_body(system_prompt, messages, tools);

        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
            self.model
        );
        let resp = self
            .http
            .post(url)
            .header("x-goog-api-key", key)
            .json(&body)
            .send()
            .await
            .map_err(|e| AiError::ProviderHttp(redact_secrets(&e.to_string())))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(AiError::ProviderHttp(format!(
                "gemini HTTP {status}: {}",
                redact_secrets(&text)
            )));
        }

        let json: Value = resp
            .json()
            .await
            .map_err(|e| AiError::ProviderHttp(e.to_string()))?;

        let parts = json["candidates"][0]["content"]["parts"]
            .as_array()
            .cloned()
            .unwrap_or_default();

        let mut text_parts = Vec::new();
        let mut tool_calls = Vec::new();
        for (idx, part) in parts.iter().enumerate() {
            let is_thought = part["thought"].as_bool().unwrap_or(false);
            if !is_thought && let Some(t) = part["text"].as_str() {
                text_parts.push(t.to_string());
            }
            if let Some(fc) = part.get("functionCall")
                && let Some(name) = fc["name"].as_str()
            {
                let thought_signature = part
                    .get("thoughtSignature")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                tool_calls.push(ToolCallRequest {
                    id: format!("gemini-{idx}"),
                    name: name.to_string(),
                    arguments: fc
                        .get("args")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({})),
                    thought_signature,
                });
            }
        }

        Ok(ModelTurn {
            provider: self.id().to_string(),
            model: self.model.clone(),
            text: if text_parts.is_empty() {
                None
            } else {
                Some(text_parts.join("\n"))
            },
            tool_calls,
        })
    }
}

pub struct OpenAiProvider {
    http: Client,
    api_key: Option<SecretString>,
    base_url: String,
    model: String,
}

impl OpenAiProvider {
    pub fn new(
        http: Client,
        api_key: Option<SecretString>,
        base_url: String,
        model: String,
    ) -> Self {
        Self {
            http,
            api_key,
            base_url,
            model,
        }
    }
}

#[async_trait]
impl ModelProvider for OpenAiProvider {
    fn id(&self) -> &'static str {
        "openai"
    }
    fn label(&self) -> &'static str {
        "OpenAI / Compatível"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn is_local(&self) -> bool {
        false
    }
    fn is_configured(&self) -> bool {
        self.api_key
            .as_ref()
            .map(|k| !k.expose_secret().trim().is_empty())
            .unwrap_or(false)
    }

    async fn complete_with_tools(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<ModelTurn, AiError> {
        let key = self
            .api_key
            .as_ref()
            .map(|k| k.expose_secret())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AiError::ProviderUnconfigured("openai".to_string()))?;

        let mut wire_messages = vec![serde_json::json!({
            "role": "system",
            "content": system_prompt
        })];

        for msg in messages {
            match msg {
                ChatMessage::User { content } => wire_messages.push(serde_json::json!({
                    "role": "user",
                    "content": redact_secrets(content)
                })),
                ChatMessage::Assistant {
                    content,
                    tool_calls,
                } => {
                    let calls: Vec<Value> = tool_calls
                        .iter()
                        .map(|tc| {
                            serde_json::json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.arguments.to_string(),
                                }
                            })
                        })
                        .collect();
                    let mut obj = serde_json::json!({
                        "role": "assistant",
                        "content": content.as_deref().map(redact_secrets),
                    });
                    if !calls.is_empty() {
                        obj["tool_calls"] = Value::Array(calls);
                    }
                    wire_messages.push(obj);
                }
                ChatMessage::ToolResult {
                    call_id, content, ..
                } => wire_messages.push(serde_json::json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": redact_secrets(content),
                })),
            }
        }

        let wire_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": sanitize_openai_parameters_schema(&t.parameters_schema),
                    }
                })
            })
            .collect();

        let endpoint = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let resp = self
            .http
            .post(endpoint)
            .bearer_auth(key)
            .json(&serde_json::json!({
                "model": self.model,
                "messages": wire_messages,
                "tools": wire_tools,
            }))
            .send()
            .await
            .map_err(|e| AiError::ProviderHttp(redact_secrets(&e.to_string())))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(AiError::ProviderHttp(format!(
                "openai HTTP {status}: {}",
                redact_secrets(&text)
            )));
        }

        let json: Value = resp
            .json()
            .await
            .map_err(|e| AiError::ProviderHttp(e.to_string()))?;
        let msg = &json["choices"][0]["message"];
        let text = msg["content"].as_str().map(|s| s.to_string());

        let mut tool_calls = Vec::new();
        if let Some(arr) = msg["tool_calls"].as_array() {
            for tc in arr {
                let id = tc["id"].as_str().unwrap_or("call").to_string();
                let name = tc["function"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let raw_args = tc["function"]["arguments"].as_str().unwrap_or("{}");
                let arguments: Value =
                    serde_json::from_str(raw_args).unwrap_or_else(|_| serde_json::json!({}));
                if !name.is_empty() {
                    tool_calls.push(ToolCallRequest {
                        id,
                        name,
                        arguments,
                        thought_signature: None,
                    });
                }
            }
        }

        Ok(ModelTurn {
            provider: self.id().to_string(),
            model: self.model.clone(),
            text,
            tool_calls,
        })
    }
}

pub struct AnthropicProvider {
    http: Client,
    api_key: Option<SecretString>,
    model: String,
}

impl AnthropicProvider {
    pub fn new(http: Client, api_key: Option<SecretString>, model: String) -> Self {
        Self {
            http,
            api_key,
            model,
        }
    }
}

#[async_trait]
impl ModelProvider for AnthropicProvider {
    fn id(&self) -> &'static str {
        "anthropic"
    }
    fn label(&self) -> &'static str {
        "Anthropic Claude"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn is_local(&self) -> bool {
        false
    }
    fn is_configured(&self) -> bool {
        self.api_key
            .as_ref()
            .map(|k| !k.expose_secret().trim().is_empty())
            .unwrap_or(false)
    }

    async fn complete_with_tools(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<ModelTurn, AiError> {
        let key = self
            .api_key
            .as_ref()
            .map(|k| k.expose_secret())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AiError::ProviderUnconfigured("anthropic".to_string()))?;

        let wire_messages: Vec<Value> = messages
            .iter()
            .map(|m| match m {
                ChatMessage::User { content } => serde_json::json!({
                    "role": "user",
                    "content": redact_secrets(content),
                }),
                ChatMessage::Assistant {
                    content,
                    tool_calls,
                } => {
                    let mut blocks = Vec::new();
                    if let Some(txt) = content {
                        blocks.push(
                            serde_json::json!({ "type": "text", "text": redact_secrets(txt) }),
                        );
                    }
                    for tc in tool_calls {
                        blocks.push(serde_json::json!({
                            "type": "tool_use",
                            "id": tc.id,
                            "name": tc.name,
                            "input": tc.arguments,
                        }));
                    }
                    serde_json::json!({ "role": "assistant", "content": blocks })
                }
                ChatMessage::ToolResult {
                    call_id, content, ..
                } => serde_json::json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": call_id,
                        "content": redact_secrets(content),
                    }]
                }),
            })
            .collect();

        let wire_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters_schema,
                })
            })
            .collect();

        let resp = self
            .http
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
            .json(&serde_json::json!({
                "model": self.model,
                "max_tokens": 1024,
                "system": system_prompt,
                "messages": wire_messages,
                "tools": wire_tools,
            }))
            .send()
            .await
            .map_err(|e| AiError::ProviderHttp(redact_secrets(&e.to_string())))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(AiError::ProviderHttp(format!(
                "anthropic HTTP {status}: {}",
                redact_secrets(&text)
            )));
        }

        let json: Value = resp
            .json()
            .await
            .map_err(|e| AiError::ProviderHttp(e.to_string()))?;

        let mut text_parts = Vec::new();
        let mut tool_calls = Vec::new();
        if let Some(blocks) = json["content"].as_array() {
            for block in blocks {
                match block["type"].as_str() {
                    Some("text") => {
                        if let Some(t) = block["text"].as_str() {
                            text_parts.push(t.to_string());
                        }
                    }
                    Some("tool_use") => {
                        let id = block["id"].as_str().unwrap_or("call").to_string();
                        let name = block["name"].as_str().unwrap_or_default().to_string();
                        if !name.is_empty() {
                            tool_calls.push(ToolCallRequest {
                                id,
                                name,
                                arguments: block
                                    .get("input")
                                    .cloned()
                                    .unwrap_or_else(|| serde_json::json!({})),
                                thought_signature: None,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }

        Ok(ModelTurn {
            provider: self.id().to_string(),
            model: self.model.clone(),
            text: if text_parts.is_empty() {
                None
            } else {
                Some(text_parts.join("\n"))
            },
            tool_calls,
        })
    }
}

pub struct OllamaProvider {
    http: Client,
    base_url: String,
    model: String,
}

impl OllamaProvider {
    pub fn new(http: Client, base_url: String, model: String) -> Self {
        Self {
            http,
            base_url,
            model,
        }
    }
}

#[async_trait]
impl ModelProvider for OllamaProvider {
    fn id(&self) -> &'static str {
        "ollama"
    }
    fn label(&self) -> &'static str {
        "Ollama (Local)"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn is_local(&self) -> bool {
        true
    }
    fn is_configured(&self) -> bool {
        !self.base_url.trim().is_empty() && !self.model.trim().is_empty()
    }

    async fn complete_with_tools(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<ModelTurn, AiError> {
        let mut wire_messages = vec![serde_json::json!({
            "role": "system",
            "content": system_prompt,
        })];

        for m in messages {
            match m {
                ChatMessage::User { content } => wire_messages.push(serde_json::json!({
                    "role": "user",
                    "content": content,
                })),
                ChatMessage::Assistant {
                    content,
                    tool_calls,
                } => {
                    let calls: Vec<Value> = tool_calls
                        .iter()
                        .map(|tc| {
                            serde_json::json!({
                                "function": { "name": tc.name, "arguments": tc.arguments }
                            })
                        })
                        .collect();
                    let mut obj = serde_json::json!({
                        "role": "assistant",
                        "content": content.clone().unwrap_or_default(),
                    });
                    if !calls.is_empty() {
                        obj["tool_calls"] = Value::Array(calls);
                    }
                    wire_messages.push(obj);
                }
                ChatMessage::ToolResult { content, .. } => wire_messages.push(serde_json::json!({
                    "role": "tool",
                    "content": content,
                })),
            }
        }

        let wire_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": sanitize_openai_parameters_schema(&t.parameters_schema),
                    }
                })
            })
            .collect();

        let endpoint = format!("{}/api/chat", self.base_url.trim_end_matches('/'));
        let resp = self
            .http
            .post(endpoint)
            .json(&serde_json::json!({
                "model": self.model,
                "stream": false,
                "messages": wire_messages,
                "tools": wire_tools,
            }))
            .send()
            .await
            .map_err(|e| AiError::ProviderHttp(e.to_string()))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(AiError::ProviderHttp(format!(
                "ollama HTTP {status}: {text}"
            )));
        }

        let json: Value = resp
            .json()
            .await
            .map_err(|e| AiError::ProviderHttp(e.to_string()))?;
        let msg = &json["message"];
        let text = msg["content"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string());

        let mut tool_calls = Vec::new();
        if let Some(arr) = msg["tool_calls"].as_array() {
            for (idx, tc) in arr.iter().enumerate() {
                if let Some(name) = tc["function"]["name"].as_str() {
                    tool_calls.push(ToolCallRequest {
                        id: format!("ollama-{idx}"),
                        name: name.to_string(),
                        arguments: tc["function"]
                            .get("arguments")
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!({})),
                        thought_signature: None,
                    });
                }
            }
        }

        Ok(ModelTurn {
            provider: self.id().to_string(),
            model: self.model.clone(),
            text,
            tool_calls,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_request_uses_parameters_json_schema_coalesces_tool_results_and_keeps_thought_signature()
     {
        let tools = vec![ToolDefinition {
            name: "get_task_status".to_string(),
            description: "Get task status".to_string(),
            parameters_schema: serde_json::json!({
                "$schema": "http://json-schema.org/draft-07/schema#",
                "type": "object",
                "properties": { "task_id": { "type": "string", "format": "uuid" } },
                "additionalProperties": false,
                "required": ["task_id"]
            }),
        }];

        let messages = vec![
            ChatMessage::User {
                content: "Check cluster and quotas".to_string(),
            },
            ChatMessage::Assistant {
                content: None,
                tool_calls: vec![
                    ToolCallRequest {
                        id: "gemini-0".to_string(),
                        name: "get_cluster_status".to_string(),
                        arguments: serde_json::json!({}),
                        thought_signature: Some("sig123".to_string()),
                    },
                    ToolCallRequest {
                        id: "gemini-1".to_string(),
                        name: "get_quota_summary".to_string(),
                        arguments: serde_json::json!({}),
                        thought_signature: None,
                    },
                ],
            },
            ChatMessage::ToolResult {
                call_id: "gemini-0".to_string(),
                tool_name: "get_cluster_status".to_string(),
                content: "<observed_data>ok</observed_data>".to_string(),
            },
            ChatMessage::ToolResult {
                call_id: "gemini-1".to_string(),
                tool_name: "get_quota_summary".to_string(),
                content: "<observed_data>8</observed_data>".to_string(),
            },
        ];

        let body = build_gemini_request_body("system", &messages, &tools);

        let decl = &body["tools"][0]["function_declarations"][0];
        assert!(decl.get("parameters").is_none());
        let schema = &decl["parametersJsonSchema"];
        assert!(schema.is_object());
        assert!(schema.get("$schema").is_none());
        assert_eq!(schema["additionalProperties"], false);

        let contents = body["contents"].as_array().expect("contents array");
        assert_eq!(contents.len(), 3, "user -> model -> single coalesced user");
        assert_eq!(contents[0]["role"], "user");
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[1]["parts"][0]["thoughtSignature"], "sig123");
        assert_eq!(contents[2]["role"], "user");
        let response_parts = contents[2]["parts"].as_array().expect("parts array");
        assert_eq!(response_parts.len(), 2);
        assert_eq!(
            response_parts[0]["functionResponse"]["name"],
            "get_cluster_status"
        );
        assert_eq!(
            response_parts[1]["functionResponse"]["name"],
            "get_quota_summary"
        );
    }

    #[test]
    fn openai_parameters_schema_strips_meta_and_ensures_properties_object() {
        let empty_args = serde_json::json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "title": "EmptyArgs",
            "type": "object",
            "additionalProperties": false
        });
        let sanitized_empty = sanitize_openai_parameters_schema(&empty_args);
        assert!(sanitized_empty.get("$schema").is_none());
        assert_eq!(sanitized_empty["type"], "object");
        assert_eq!(sanitized_empty["properties"], serde_json::json!({}));

        let create_args = serde_json::json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "title": "CreateResourceArgs",
            "type": "object",
            "properties": {
                "hostname": { "type": "string" }
            },
            "required": ["hostname"]
        });
        let sanitized_create = sanitize_openai_parameters_schema(&create_args);
        assert!(sanitized_create.get("$schema").is_none());
        assert_eq!(sanitized_create["properties"]["hostname"]["type"], "string");
        assert_eq!(
            sanitized_create["required"],
            serde_json::json!(["hostname"])
        );
    }
}
