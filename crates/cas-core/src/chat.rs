//! Codex's account-authenticated Responses transport shared with the CAS registry.

mod transport;

pub use transport::{ChatStreamEvent, Recovery, StreamFailure};

use crate::remote::{models_url, responses_url};
use crate::{Cas, CasError, Result};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

const CLIENT_VERSION: &str = "0.171.0";

#[derive(Clone, Debug)]
pub struct ChatModel {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub supports_web_search: bool,
    pub supports_reasoning_summary: bool,
    pub summary_options: Vec<String>,
    pub speed_modes: Vec<SpeedMode>,
}

impl ChatModel {
    fn from_catalog(value: &Value) -> Option<Self> {
        if value
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|v| v != "list")
        {
            return None;
        }
        let id = value.get("slug")?.as_str()?.to_owned();
        let efforts = value
            .get("supported_reasoning_levels")
            .or_else(|| value.get("supported_reasoning_efforts"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|level| {
                level
                    .as_str()
                    .or_else(|| level.get("effort").and_then(Value::as_str))
            })
            .map(str::to_owned)
            .collect();
        let summary_options = summary_values(&value["supported_reasoning_summaries"]);
        let summaries = value["supports_reasoning_summaries"].as_bool();
        let parameter = value["supports_reasoning_summary_parameter"].as_bool();
        let supports_reasoning_summary = summaries != Some(false)
            && parameter != Some(false)
            && (summaries == Some(true) || parameter == Some(true) || !summary_options.is_empty());
        Some(Self {
            name: value
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_owned(),
            id,
            efforts,
            default_effort: value
                .get("default_reasoning_level")
                .or_else(|| value.get("default_reasoning_effort"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            context_window: ["max_context_window", "context_window"]
                .into_iter()
                .filter_map(|key| value.get(key).and_then(Value::as_u64))
                .filter(|&n| n > 0)
                .max(),
            max_output_tokens: value
                .get("max_output_tokens")
                .and_then(Value::as_u64)
                .filter(|&n| n > 0),
            supports_web_search: matches!(
                value.get("web_search_tool_type").and_then(Value::as_str),
                Some("text" | "text_and_image")
            ),
            supports_reasoning_summary,
            summary_options,
            speed_modes: SpeedMode::from_catalog(value),
        })
    }

    pub fn supports_speed(&self, speed: SpeedMode) -> bool {
        speed == SpeedMode::Standard || self.speed_modes.contains(&speed)
    }
}

/// User-facing speed selection, independent of reasoning effort. Fast uses
/// the Codex backend's historical `priority` wire identifier.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeedMode {
    #[default]
    #[serde(alias = "default")]
    Standard,
    #[serde(alias = "priority")]
    Fast,
    Ultrafast,
}

impl SpeedMode {
    pub const ALL: [Self; 3] = [Self::Standard, Self::Fast, Self::Ultrafast];

    pub fn name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Fast => "fast",
            Self::Ultrafast => "ultrafast",
        }
    }

    pub fn wire_value(self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::Fast => Some("priority"),
            Self::Ultrafast => Some("ultrafast"),
        }
    }

    fn from_catalog(value: &Value) -> Vec<Self> {
        // An explicit modern list is authoritative, even when empty. Only
        // older catalogs without it use additional_speed_tiers.
        let tiers = value["service_tiers"]
            .as_array()
            .or_else(|| value["additional_speed_tiers"].as_array());
        let mut modes = Vec::new();
        for tier in tiers.into_iter().flatten() {
            let id = tier.as_str().or_else(|| tier["id"].as_str());
            if let Some(mode) = id.and_then(|id| id.parse::<Self>().ok())
                && mode != Self::Standard
                && !modes.contains(&mode)
            {
                modes.push(mode);
            }
        }
        modes
    }
}

impl std::str::FromStr for SpeedMode {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "standard" | "default" => Ok(Self::Standard),
            "fast" | "priority" => Ok(Self::Fast),
            "ultrafast" => Ok(Self::Ultrafast),
            _ => Err("expected standard, fast, or ultrafast"),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolMode {
    Must,
    Optional,
    Disable,
}

impl ToolMode {
    pub const ALL: [Self; 3] = [Self::Must, Self::Optional, Self::Disable];

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == value)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Must => "must",
            Self::Optional => "optional",
            Self::Disable => "disable",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct ChatTools {
    pub search_mode: ToolMode,
    pub draw_mode: ToolMode,
}

impl ChatTools {
    pub const NONE: Self = Self {
        search_mode: ToolMode::Disable,
        draw_mode: ToolMode::Disable,
    };
    pub const REQUIRE_DRAW: Self = Self {
        draw_mode: ToolMode::Must,
        ..Self::NONE
    };

    pub fn both_required(self) -> bool {
        self.search_mode == ToolMode::Must && self.draw_mode == ToolMode::Must
    }
}

impl Default for ChatTools {
    fn default() -> Self {
        Self {
            search_mode: ToolMode::Optional,
            ..Self::NONE
        }
    }
}

pub struct ChatRequest<'a> {
    pub session_id: &'a str,
    pub model: &'a ChatModel,
    pub effort: Option<&'a str>,
    pub summary: Option<&'a str>,
    pub speed: SpeedMode,
    pub input: &'a [Value],
    pub tools: ChatTools,
}

impl ChatRequest<'_> {
    fn payload(&self) -> Value {
        let web_search = self.tools.search_mode == ToolMode::Must
            || (self.tools.search_mode == ToolMode::Optional && self.model.supports_web_search);
        let mut tools = Vec::new();
        let mut include = vec!["reasoning.encrypted_content"];
        if web_search {
            tools.push(json!({"type":"web_search"}));
            include.push("web_search_call.action.sources");
        }
        if self.tools.draw_mode != ToolMode::Disable {
            tools.push(json!({"type":"image_generation","output_format":"png","partial_images":1}));
        }
        let required = match (self.tools.search_mode, self.tools.draw_mode) {
            (ToolMode::Must, _) => Some("web_search"),
            (_, ToolMode::Must) => Some("image_generation"),
            _ => None,
        };
        let tool_choice = match required {
            Some(kind) if tools.len() > 1 => json!({"type": kind}),
            Some(_) => json!("required"),
            None => json!("auto"),
        };
        let mut payload = json!({
            "model": self.model.id,
            "instructions": "You are a helpful assistant.",
            "input": self.input,
            "stream": true,
            "store": false,
            "tools": tools,
            "tool_choice": tool_choice,
            "parallel_tool_calls": false,
            "include": include,
            "prompt_cache_key": self.session_id,
        });
        let mut reasoning = Map::new();
        for (key, value) in [("effort", self.effort), ("summary", self.summary)] {
            if let Some(value) = value {
                reasoning.insert(key.into(), json!(value));
            }
        }
        if !reasoning.is_empty() {
            payload["reasoning"] = reasoning.into();
        }
        if let Some(max) = self.model.max_output_tokens {
            payload["max_output_tokens"] = json!(max);
        }
        if let Some(tier) = self.speed.wire_value() {
            payload["service_tier"] = json!(tier);
        }
        payload
    }
}

pub struct ChatResponse {
    pub status: ChatStatus,
    pub id: Option<String>,
    pub output: Vec<Value>,
    pub usage: Option<Value>,
    pub tool_usage: Option<Value>,
    /// Tier reported by the upstream response; never inferred from the request.
    pub service_tier: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatStatus {
    Completed,
    Incomplete(String),
    Failed(String),
}

#[derive(Clone)]
pub struct ChatClient {
    cas: Cas,
    account_id: String,
    http: Client,
    streaming: Arc<Mutex<transport::Transport>>,
}

impl ChatClient {
    pub fn new(cas: Cas, account_id: String) -> Result<Self> {
        let http = Client::builder()
            .user_agent("curl/8.18.0")
            .connect_timeout(Duration::from_secs(10))
            .timeout(None)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            cas,
            account_id,
            http,
            streaming: Arc::new(Mutex::new(transport::Transport::new()?)),
        })
    }

    fn send(&self, build: impl Fn() -> RequestBuilder) -> Result<Response> {
        let mut credentials = self.cas.chat_credentials(&self.account_id, None)?;
        let send = |credentials: &crate::remote::Credentials| -> Result<Response> {
            let mut builder = build()
                .bearer_auth(&credentials.access_token)
                .header("originator", "codex_cli_rs");
            if let Some(account_id) = credentials.account_id.as_deref() {
                builder = builder.header("ChatGPT-Account-ID", account_id);
            }
            Ok(builder.send()?)
        };
        let mut response = send(&credentials)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            credentials = self
                .cas
                .chat_credentials(&self.account_id, Some(&credentials.access_token))?;
            response = send(&credentials)?;
        }
        Ok(response)
    }

    pub fn models(&self) -> Result<Vec<ChatModel>> {
        let mut url = parse_url(&models_url())?;
        if !url.query_pairs().any(|(key, _)| key == "client_version") {
            url.query_pairs_mut()
                .append_pair("client_version", CLIENT_VERSION);
        }
        let response = self.send(|| {
            self.http
                .get(url.clone())
                .timeout(Duration::from_secs(30))
                .header("Accept", "application/json")
        })?;
        let catalog: Value = require_success(response)?.json()?;
        let models = catalog
            .get("models")
            .and_then(Value::as_array)
            .ok_or_else(|| CasError::Remote("model catalog missing models".into()))?;
        Ok(models.iter().filter_map(ChatModel::from_catalog).collect())
    }

    pub fn summary_options(&self, model: &ChatModel) -> Result<Vec<String>> {
        if !model.supports_reasoning_summary {
            return Ok(Vec::new());
        }
        if !model.summary_options.is_empty() {
            return Ok(model.summary_options.clone());
        }

        // The current Codex catalog advertises support without listing values.
        // Ask the validator for its enum without submitting a valid generation request.
        let session_id = Uuid::new_v4().to_string();
        let payload = ChatRequest {
            session_id: &session_id,
            model,
            effort: None,
            summary: Some("__cachat_summary_values__"),
            speed: SpeedMode::Standard,
            input: &[json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Hi"}]})],
            tools: ChatTools::NONE,
        }.payload();
        let url = parse_url(&responses_url())?;
        let response = self.send(|| {
            self.http
                .post(url.clone())
                .header("Accept", "text/event-stream")
                .header("session_id", &session_id)
                .json(&payload)
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(Vec::new());
        }
        let error = response.json::<Value>().ok();
        if status == StatusCode::BAD_REQUEST
            && let Some(options) = error.as_ref().and_then(summary_validation_options)
        {
            return Ok(options);
        }
        Err(request_error(status, error.as_ref()))
    }

    pub fn draw(&self, turn_id: Uuid, prompt: &str, images: &[&str]) -> Result<ChatResponse> {
        let mut payload = json!({
            "prompt": prompt,
            "background": "opaque",
            "quality": "auto",
            "size": "auto",
        });
        let operation = if images.is_empty() {
            "generations"
        } else {
            payload["images"] = images.iter().map(|url| json!({"image_url": url})).collect();
            "edits"
        };

        // Codex serves Images alongside Responses on the same account-authenticated base URL.
        let mut url = parse_url(&responses_url())?;
        url.path_segments_mut()
            .map_err(|_| CasError::Remote("invalid Codex service URL".into()))?
            .pop_if_empty()
            .pop()
            .extend(["images", operation]);
        let turn_id = turn_id.to_string();
        let response = self.send(|| {
            self.http
                .post(url.clone())
                .timeout(Duration::from_secs(300))
                .header("Accept", "application/json")
                .header("x-codex-image-turn-id", &turn_id)
                .json(&payload)
        })?;
        let body: Value = require_success(response)?.json()?;
        let result = body
            .pointer("/data/0/b64_json")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|data| !data.is_empty())
            .ok_or_else(|| CasError::Remote("image request returned no image data".into()))?;
        Ok(ChatResponse {
            status: ChatStatus::Completed,
            id: None,
            output: vec![
                json!({"type":"image_generation_call","status":"completed","result":result}),
            ],
            usage: None,
            tool_usage: None,
            service_tier: None,
        })
    }

    pub fn stream(
        &self,
        request: ChatRequest<'_>,
        on_event: impl FnMut(ChatStreamEvent<'_>) -> io::Result<()>,
    ) -> Result<ChatResponse> {
        if !request.model.supports_speed(request.speed) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "model {} does not advertise {} speed",
                    request.model.id,
                    request.speed.name()
                ),
            )
            .into());
        }
        if request.tools.both_required() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a turn can require only one hosted tool",
            )
            .into());
        }
        let url = parse_url(&responses_url())?;
        let mut transport = self
            .streaming
            .lock()
            .map_err(|_| CasError::Remote("stream transport lock poisoned".into()))?;
        transport.stream(
            url,
            request.session_id,
            &request.payload(),
            |rejected| self.cas.chat_credentials(&self.account_id, rejected),
            on_event,
        )
    }
}

fn summary_values(value: &Value) -> Vec<String> {
    let mut modes = Vec::new();
    for mode in value.as_array().into_iter().flatten() {
        if let Some(mode) = mode.as_str().or_else(|| mode["summary"].as_str()) {
            push_summary_mode(&mut modes, mode);
        }
    }
    modes
}

fn push_summary_mode(modes: &mut Vec<String>, mode: &str) {
    if !mode.is_empty()
        && mode.len() <= 64
        && mode
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        && !modes.iter().any(|value| value == mode)
    {
        modes.push(mode.into());
    }
}

fn summary_validation_options(payload: &Value) -> Option<Vec<String>> {
    let error = &payload["error"];
    if error["code"] != "invalid_value" || error["param"] != "reasoning.summary" {
        return None;
    }
    let mut modes = summary_values(&error["supported_values"]);
    if modes.is_empty()
        && let Some((_, values)) = error["message"]
            .as_str()
            .and_then(|s| s.split_once("Supported values are:"))
    {
        for value in values.split('\'').skip(1).step_by(2) {
            push_summary_mode(&mut modes, value);
        }
    }
    Some(modes)
}

fn require_success(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(request_error(
        status,
        response.json::<Value>().ok().as_ref(),
    ))
}

fn request_error(status: StatusCode, payload: Option<&Value>) -> CasError {
    let detail = payload
        .map(|value| error_reason(value, "request rejected"))
        .unwrap_or_else(|| "request rejected".into());
    CasError::Remote(format!("HTTP {status}: {detail}"))
}

fn parse_url(url: &str) -> Result<Url> {
    Url::parse(url).map_err(|_| CasError::Remote("invalid Codex service URL".into()))
}

fn error_reason(value: &Value, default: &str) -> String {
    [
        "/error/message",
        "/detail/message",
        "/incomplete_details/reason",
        "/message",
        "/detail",
    ]
    .iter()
    .find_map(|path| value.pointer(path).and_then(Value::as_str))
    .unwrap_or(default)
    .chars()
    .filter(|ch| !ch.is_control())
    .take(500)
    .collect()
}

#[derive(Default)]
struct ResponseItems {
    items: BTreeMap<u64, Value>,
}

impl ResponseItems {
    fn event(&mut self, mut event: Value) -> Option<ChatResponse> {
        match event.get("type").and_then(Value::as_str) {
            Some("response.output_item.done") => {
                if let Some(index) = event.get("output_index").and_then(Value::as_u64) {
                    self.items.insert(index, event["item"].take());
                }
            }
            Some("response.completed" | "response.incomplete" | "response.failed" | "error") => {
                let mut response = event["response"].take();
                if !response.is_object() {
                    response = json!({});
                }
                let status = match event["type"].as_str() {
                    Some("response.completed") => ChatStatus::Completed,
                    Some("response.incomplete") => {
                        ChatStatus::Incomplete(error_reason(&response, "incomplete"))
                    }
                    Some("response.failed") => {
                        ChatStatus::Failed(error_reason(&response, "response failed"))
                    }
                    _ => ChatStatus::Failed(error_reason(&event, "stream error")),
                };
                if let Value::Array(output) = response["output"].take() {
                    for (index, item) in output.into_iter().enumerate() {
                        self.items.entry(index as u64).or_insert(item);
                    }
                }
                return Some(ChatResponse {
                    status,
                    id: response["id"].as_str().map(str::to_owned),
                    output: std::mem::take(&mut self.items)
                        .into_values()
                        .filter(|item| item.is_object())
                        .collect(),
                    usage: present(response["usage"].take()),
                    tool_usage: present(response["tool_usage"].take()),
                    service_tier: response["service_tier"].as_str().map(str::to_owned),
                });
            }
            _ => {}
        }
        None
    }
}

fn present(value: Value) -> Option<Value> {
    (!value.is_null()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_tiers_follow_account_catalog_and_keep_standard_unmodified() {
        let model = ChatModel::from_catalog(&json!({
            "slug":"fixture", "service_tiers":[
                {"id":"priority","name":"Fast"}, {"id":"ultrafast","name":"Ultrafast"},
                {"id":"fast"}, {"id":"flex"}, {"id":"unknown"}
            ]
        }))
        .unwrap();
        assert_eq!(model.speed_modes, [SpeedMode::Fast, SpeedMode::Ultrafast]);
        for (speed, expected) in [
            (SpeedMode::Standard, None),
            (SpeedMode::Fast, Some("priority")),
            (SpeedMode::Ultrafast, Some("ultrafast")),
        ] {
            assert!(model.supports_speed(speed));
            let payload = ChatRequest {
                session_id: "session",
                model: &model,
                effort: Some("high"),
                summary: None,
                speed,
                input: &[],
                tools: ChatTools::NONE,
            }
            .payload();
            assert_eq!(
                payload.get("service_tier").and_then(Value::as_str),
                expected
            );
            assert_eq!(payload["reasoning"]["effort"], "high");
        }
        let legacy = ChatModel::from_catalog(&json!({
            "slug":"legacy", "additional_speed_tiers":["fast","ultrafast"]
        }))
        .unwrap();
        assert_eq!(legacy.speed_modes, model.speed_modes);
        let unavailable = ChatModel::from_catalog(&json!({
            "slug":"unavailable", "service_tiers":[], "additional_speed_tiers":["ultrafast"]
        }))
        .unwrap();
        assert!(unavailable.supports_speed(SpeedMode::Standard));
        assert!(!unavailable.supports_speed(SpeedMode::Ultrafast));
        let fast_only = ChatModel::from_catalog(&json!({
            "slug":"fast-only", "service_tiers":[{"id":"priority"}]
        }))
        .unwrap();
        assert!(fast_only.supports_speed(SpeedMode::Fast));
        assert!(!fast_only.supports_speed(SpeedMode::Ultrafast));
    }

    #[test]
    fn response_service_tier_is_reported_without_inferring_a_missing_value() {
        for tier in [Some("ultrafast"), Some("priority"), Some("default"), None] {
            let response = ResponseItems::default()
                .event(json!({
                    "type":"response.completed", "response":{"service_tier":tier}
                }))
                .unwrap();
            assert_eq!(response.service_tier.as_deref(), tier);
        }
    }

    #[test]
    fn reads_done_items_even_when_aggregate_output_is_empty() {
        let events = [
            json!({"type":"response.output_item.done","output_index":1,"item":{"type":"message"}}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"image_generation_call","result":"aW1hZ2U="}}),
            json!({"type":"response.completed","response":{"id":"response","output":[],"usage":{"input_tokens":12}}}),
        ];
        let mut state = ResponseItems::default();
        let result = events
            .into_iter()
            .find_map(|event| state.event(event))
            .unwrap();
        assert_eq!(result.status, ChatStatus::Completed);
        assert_eq!(result.output[0]["result"], "aW1hZ2U=");
        assert_eq!(result.output[1]["type"], "message");
        assert_eq!(result.usage.unwrap()["input_tokens"], 12);
    }

    #[test]
    fn model_limits_are_optional_and_use_the_largest_reported_window() {
        let catalog =
            json!({"slug":"fixture", "context_window":500000, "max_context_window":872000});
        let model = ChatModel::from_catalog(&catalog).unwrap();
        let payload = ChatRequest {
            session_id: "test",
            model: &model,
            effort: None,
            summary: None,
            speed: SpeedMode::Standard,
            input: &[],
            tools: ChatTools::NONE,
        }
        .payload();
        assert_eq!(model.context_window, Some(872000));
        assert!(payload.get("max_output_tokens").is_none());
        assert_eq!(payload["stream"], true);
    }

    #[test]
    fn search_and_draw_modes_select_the_hosted_tools() {
        let model = ChatModel::from_catalog(
            &json!({"slug":"fixture","web_search_tool_type":"text_and_image"}),
        )
        .unwrap();
        let payload = |model: &ChatModel, tools| {
            ChatRequest {
                session_id: "session",
                model,
                effort: None,
                summary: None,
                speed: SpeedMode::Standard,
                input: &[],
                tools,
            }
            .payload()
        };
        let auto = payload(&model, ChatTools::default());
        let forced = payload(
            &model,
            ChatTools {
                search_mode: ToolMode::Must,
                ..ChatTools::NONE
            },
        );
        assert_eq!(auto["tools"], json!([{"type":"web_search"}]));
        assert_eq!(auto["tools"], forced["tools"]);
        assert_eq!(auto["include"], forced["include"]);
        assert_eq!(auto["prompt_cache_key"], forced["prompt_cache_key"]);
        assert_eq!(auto["tool_choice"], "auto");
        assert_eq!(forced["tool_choice"], "required");
        assert_eq!(payload(&model, ChatTools::NONE)["tools"], json!([]));
        let unavailable =
            ChatModel::from_catalog(&json!({"slug":"fixture","web_search_tool_type":"none"}))
                .unwrap();
        assert_eq!(
            payload(&unavailable, ChatTools::default())["tools"],
            json!([])
        );

        let optional = ChatTools {
            draw_mode: ToolMode::Optional,
            ..ChatTools::default()
        };
        let both_tools = json!([
            {"type":"web_search"},
            {"type":"image_generation","output_format":"png","partial_images":1}
        ]);
        let both_optional = payload(&model, optional);
        assert_eq!(both_optional["tools"], both_tools);
        assert_eq!(both_optional["tool_choice"], "auto");

        let draw_required = payload(
            &model,
            ChatTools {
                draw_mode: ToolMode::Must,
                ..optional
            },
        );
        assert_eq!(draw_required["tools"], both_tools);
        assert_eq!(
            draw_required["tool_choice"],
            json!({"type":"image_generation"})
        );
        let search_required = payload(
            &model,
            ChatTools {
                search_mode: ToolMode::Must,
                ..optional
            },
        );
        assert_eq!(search_required["tools"], both_tools);
        assert_eq!(search_required["tool_choice"], json!({"type":"web_search"}));

        let draw_alone = payload(&model, ChatTools::REQUIRE_DRAW);
        assert_eq!(draw_alone["tools"], json!([both_tools[1]]));
        assert_eq!(draw_alone["tool_choice"], "required");
        let optional_alone = payload(&unavailable, optional);
        assert_eq!(optional_alone["tools"], draw_alone["tools"]);
        assert_eq!(optional_alone["tool_choice"], "auto");
    }

    #[test]
    fn reads_summary_modes_from_upstream_and_adds_only_the_selected_parameter() {
        let model = ChatModel::from_catalog(&json!({
            "slug":"fixture", "supports_reasoning_summaries":true,
            "supported_reasoning_summaries":["concise",{"summary":"new-mode"}]
        }))
        .unwrap();
        assert!(model.supports_reasoning_summary);
        assert_eq!(model.summary_options, ["concise", "new-mode"]);
        let request = |summary| {
            ChatRequest {
                session_id: "session",
                model: &model,
                effort: Some("high"),
                summary,
                speed: SpeedMode::Standard,
                input: &[],
                tools: ChatTools::NONE,
            }
            .payload()
        };
        assert_eq!(
            request(Some("new-mode"))["reasoning"],
            json!({"effort":"high","summary":"new-mode"})
        );
        assert!(request(None)["reasoning"].get("summary").is_none());
        let error = json!({"error":{"code":"invalid_value","param":"reasoning.summary",
            "message":"Invalid value: '__probe__'. Supported values are: 'concise', 'detailed', and 'auto'."}});
        assert_eq!(
            summary_validation_options(&error).unwrap(),
            ["concise", "detailed", "auto"]
        );
        assert!(
            summary_validation_options(
                &json!({"error":{"code":"invalid_value","param":"reasoning.effort"}})
            )
            .is_none()
        );
    }
}
