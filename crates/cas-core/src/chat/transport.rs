use super::{ChatResponse, ResponseItems, error_reason};
use crate::remote::Credentials;
use crate::{CasError, Result};
use eventsource_stream::Eventsource;
use futures_util::{SinkExt, StreamExt};
use reqwest::{StatusCode, Url, header::HeaderMap};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io;
use std::time::{Duration, Instant as WallClock, SystemTime};
use tokio::{
    net::TcpStream,
    runtime::{Builder, Runtime},
    time::{Instant, MissedTickBehavior, sleep_until, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{client::IntoClientRequest, protocol::Message},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const PING_EVERY: Duration = Duration::from_secs(25);
const PONG_TIMEOUT: Duration = Duration::from_secs(10);
const STREAM_RETRIES: u32 = 2;
const BETA: &str = "responses_websockets=2026-02-06";

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub enum ChatStreamEvent<'a> {
    Response(&'a Value),
    Interrupted(&'a StreamFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Recovery {
    Retry,
    Fallback,
    Stop,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamFailure {
    pub attempt: u32,
    pub transport: &'static str,
    pub kind: &'static str,
    pub message: String,
    pub recovery: Recovery,
    pub delay_ms: u64,
    pub elapsed_ms: u64,
    pub request_id: Option<String>,
    pub response_id: Option<String>,
    pub last_event: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wire {
    WebSocket,
    Sse,
}

impl Wire {
    fn name(self) -> &'static str {
        match self {
            Self::WebSocket => "websocket",
            Self::Sse => "https_sse",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailureKind {
    ConnectTimeout,
    Connect,
    Upgrade,
    Idle,
    Lost,
    Backend,
    RateLimited,
    Unauthorized,
    Rejected,
    Cancelled,
}

impl FailureKind {
    fn name(self) -> &'static str {
        match self {
            Self::ConnectTimeout => "connect_timeout",
            Self::Connect => "connection_failed",
            Self::Upgrade => "websocket_upgrade_rejected",
            Self::Idle => "stream_idle_timeout",
            Self::Lost => "stream_disconnected",
            Self::Backend => "backend_error",
            Self::RateLimited => "rate_limited",
            Self::Unauthorized => "unauthorized",
            Self::Rejected => "request_rejected",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug)]
struct Failure {
    kind: FailureKind,
    message: String,
    retry_after: Option<Duration>,
}

impl Failure {
    fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            retry_after: None,
        }
    }

    fn into_error(self) -> CasError {
        CasError::Remote(self.message)
    }
}

#[derive(Default)]
struct Trace {
    request_id: Option<String>,
    response_id: Option<String>,
    last_event: Option<String>,
}

impl Trace {
    fn record_headers(&mut self, headers: &HeaderMap) {
        self.request_id = ["x-request-id", "request-id", "cf-ray"]
            .into_iter()
            .find_map(|name| headers.get(name).and_then(|value| value.to_str().ok()))
            .map(|value| value.chars().take(128).collect());
    }

    fn event(&mut self, document: &Value) {
        if let Some(name) = document["type"].as_str() {
            self.last_event = Some(name.chars().take(100).collect());
        }
        if let Some(id) = document.pointer("/response/id").and_then(Value::as_str) {
            self.response_id = Some(id.chars().take(128).collect());
        }
    }
}

struct ConnectedSocket {
    socket: Socket,
    auth: [u8; 32],
}

pub(super) struct Transport {
    runtime: Runtime,
    http: reqwest::Client,
    route: Option<(String, Url)>,
    wire: Wire,
    socket: Option<ConnectedSocket>,
    idle: Duration,
}

impl Transport {
    pub(super) fn new() -> Result<Self> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .user_agent("curl/8.18.0")
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            runtime,
            http,
            route: None,
            wire: Wire::WebSocket,
            socket: None,
            idle: STREAM_IDLE_TIMEOUT,
        })
    }

    pub(super) fn stream(
        &mut self,
        url: Url,
        session_id: &str,
        payload: &Value,
        mut credentials: impl FnMut(Option<&str>) -> Result<Credentials>,
        mut notify: impl FnMut(ChatStreamEvent<'_>) -> io::Result<()>,
    ) -> Result<ChatResponse> {
        let route = (session_id.to_owned(), url.clone());
        if self.route.as_ref() != Some(&route) {
            self.route = Some(route);
            self.wire = if proxy_applies(&url) {
                Wire::Sse
            } else {
                Wire::WebSocket
            };
            self.socket = None;
        }
        let mut auth = credentials(None)?;
        let mut refreshed = false;
        let mut retries = 0;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let started = WallClock::now();
            let mut trace = Trace::default();
            let wire = self.wire;
            let mut deliver = |event: &Value| notify(ChatStreamEvent::Response(event));
            let result = match wire {
                Wire::WebSocket => self.runtime.block_on(websocket(
                    &mut self.socket,
                    &url,
                    session_id,
                    &auth,
                    payload,
                    self.idle,
                    &mut trace,
                    &mut deliver,
                )),
                Wire::Sse => self.runtime.block_on(sse(
                    &self.http,
                    &url,
                    session_id,
                    &auth,
                    payload,
                    self.idle,
                    &mut trace,
                    &mut deliver,
                )),
            };
            let failure = match result {
                Ok(response) => return Ok(response),
                Err(failure) => failure,
            };
            if failure.kind == FailureKind::Cancelled {
                return Err(io::Error::from(io::ErrorKind::Interrupted).into());
            }
            if wire == Wire::WebSocket {
                self.socket = None;
            }

            let reauth = failure.kind == FailureKind::Unauthorized && !refreshed;
            let recovery = if reauth {
                Recovery::Retry
            } else {
                recovery(wire, failure.kind, retries)
            };
            let delay = match recovery {
                Recovery::Retry if !reauth => {
                    failure.retry_after.unwrap_or_else(|| backoff(retries))
                }
                Recovery::Fallback => failure.retry_after.unwrap_or_default(),
                _ => Duration::ZERO,
            };
            let message = format!("{}: {}", wire.name(), failure.message);
            notify(ChatStreamEvent::Interrupted(&StreamFailure {
                attempt,
                transport: wire.name(),
                kind: failure.kind.name(),
                message,
                recovery,
                delay_ms: millis(delay),
                elapsed_ms: millis(started.elapsed()),
                request_id: trace.request_id,
                response_id: trace.response_id,
                last_event: trace.last_event,
            }))?;

            match recovery {
                Recovery::Stop => return Err(failure.into_error()),
                Recovery::Retry if reauth => {
                    auth = credentials(Some(&auth.access_token))?;
                    refreshed = true;
                }
                Recovery::Retry => retries += 1,
                Recovery::Fallback => {
                    self.wire = Wire::Sse;
                    retries = 0;
                }
            }
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
        }
    }
}

fn proxy_applies(url: &Url) -> bool {
    // The HTTPS client uses the system proxy. A direct socket would bypass it.
    url.as_str().parse().ok().is_some_and(|uri| {
        hyper_util::client::proxy::matcher::Matcher::from_system()
            .intercept(&uri)
            .is_some()
    })
}

fn recovery(wire: Wire, kind: FailureKind, retries: u32) -> Recovery {
    match kind {
        FailureKind::Upgrade if wire == Wire::WebSocket => Recovery::Fallback,
        FailureKind::ConnectTimeout
        | FailureKind::Connect
        | FailureKind::Idle
        | FailureKind::Lost
        | FailureKind::Backend
        | FailureKind::RateLimited
            if retries < STREAM_RETRIES =>
        {
            Recovery::Retry
        }
        FailureKind::ConnectTimeout
        | FailureKind::Connect
        | FailureKind::Idle
        | FailureKind::Lost
        | FailureKind::Backend
            if wire == Wire::WebSocket =>
        {
            Recovery::Fallback
        }
        _ => Recovery::Stop,
    }
}

fn millis(d: Duration) -> u64 {
    d.as_millis().try_into().unwrap_or(u64::MAX)
}

fn backoff(retries: u32) -> Duration {
    let base_ms = 500 * (1_u64 << retries.min(5));
    let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) % 250;
    Duration::from_millis(base_ms + jitter)
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get("retry-after")?.to_str().ok()?;
    value
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
        .or_else(|| {
            httpdate::parse_http_date(value)
                .ok()
                .map(|time| time.duration_since(SystemTime::now()).unwrap_or_default())
        })
}

fn status_failure(
    status: StatusCode,
    payload: Option<&Value>,
    headers: &HeaderMap,
    upgrade: bool,
) -> Failure {
    let kind = match status.as_u16() {
        401 => FailureKind::Unauthorized,
        400 | 403 | 404 | 405 | 426 | 501 if upgrade => FailureKind::Upgrade,
        408 | 425 | 500..=599 => FailureKind::Backend,
        429 if !payload.is_some_and(quota_denied) => FailureKind::RateLimited,
        _ => FailureKind::Rejected,
    };
    let reason = payload.map(|p| error_reason(p, "request rejected"));
    let message = reason.map_or_else(
        || format!("HTTP {status}"),
        |reason| format!("HTTP {status}: {reason}"),
    );
    Failure {
        kind,
        message,
        retry_after: retry_after(headers),
    }
}

fn quota_denied(payload: &Value) -> bool {
    [
        "/error/code",
        "/error/type",
        "/detail/code",
        "/detail/type",
        "/code",
    ]
    .into_iter()
    .filter_map(|path| payload.pointer(path).and_then(Value::as_str))
    .any(|tag| {
        matches!(
            tag,
            "insufficient_quota"
                | "usage_limit_reached"
                | "quota_exceeded"
                | "workspace_member_credits_depleted"
        )
    })
}

fn stream_failure(document: &Value) -> Option<Failure> {
    if document["type"] != "error" {
        return None;
    }
    if quota_denied(document) {
        return Some(Failure::new(
            FailureKind::Rejected,
            error_reason(document, "account quota exhausted"),
        ));
    }
    let code = document
        .pointer("/error/code")
        .or_else(|| document.get("code"))
        .and_then(Value::as_str);
    let mut headers = HeaderMap::new();
    for object in [document.get("headers"), document.pointer("/error/headers")] {
        if let Some((_, value)) = object.and_then(Value::as_object).and_then(|values| {
            values
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
        }) && let Some(value) = value
            .as_str()
            .map(str::to_owned)
            .or_else(|| value.as_u64().map(|n| n.to_string()))
            && let Ok(value) = value.parse()
        {
            headers.insert("retry-after", value);
            break;
        }
    }
    let retry = match code {
        Some("websocket_connection_limit_reached" | "previous_response_not_found") => {
            Some((FailureKind::Lost, "WebSocket continuation expired"))
        }
        Some("server_error" | "internal_server_error" | "overloaded") => {
            Some((FailureKind::Backend, "server temporarily unavailable"))
        }
        Some("rate_limit_exceeded") => Some((FailureKind::RateLimited, "rate limited")),
        _ => None,
    };
    if let Some((kind, description)) = retry {
        return Some(Failure {
            kind,
            message: error_reason(document, description),
            retry_after: retry_after(&headers),
        });
    }
    let status = document
        .get("status")
        .or_else(|| document.get("status_code"))?
        .as_u64()?;
    let status = StatusCode::from_u16(status.try_into().ok()?).ok()?;
    Some(status_failure(status, Some(document), &headers, false))
}

fn response_event(
    data: &str,
    trace: &mut Trace,
    output: &mut ResponseItems,
    notify: &mut impl FnMut(&Value) -> io::Result<()>,
) -> std::result::Result<Option<ChatResponse>, Failure> {
    let document: Value = serde_json::from_str(data)
        .map_err(|e| Failure::new(FailureKind::Lost, format!("invalid streaming event: {e}")))?;
    trace.event(&document);
    if let Some(failure) = stream_failure(&document) {
        return Err(failure);
    }
    notify(&document).map_err(|e| Failure::new(FailureKind::Cancelled, e.to_string()))?;
    Ok(output.event(document))
}

async fn websocket(
    cached: &mut Option<ConnectedSocket>,
    url: &Url,
    session_id: &str,
    auth: &Credentials,
    payload: &Value,
    idle: Duration,
    trace: &mut Trace,
    notify: &mut impl FnMut(&Value) -> io::Result<()>,
) -> std::result::Result<ChatResponse, Failure> {
    let auth_key: [u8; 32] = Sha256::digest(auth.access_token.as_bytes()).into();
    if cached
        .as_ref()
        .is_none_or(|connection| connection.auth != auth_key)
    {
        let mut wire_url = url.clone();
        let scheme = if url.scheme() == "http" { "ws" } else { "wss" };
        wire_url
            .set_scheme(scheme)
            .map_err(|_| Failure::new(FailureKind::Upgrade, "cannot form a WebSocket URL"))?;
        let mut request = wire_url
            .as_str()
            .into_client_request()
            .map_err(|e| Failure::new(FailureKind::Upgrade, e.to_string()))?;
        for (key, value) in [
            ("authorization", format!("Bearer {}", auth.access_token)),
            ("originator", "codex_cli_rs".into()),
            ("openai-beta", BETA.into()),
            ("user-agent", "curl/8.18.0".into()),
            ("session_id", session_id.into()),
        ] {
            request.headers_mut().insert(
                key,
                value.parse().map_err(|_| {
                    Failure::new(FailureKind::Rejected, "invalid WebSocket request header")
                })?,
            );
        }
        if let Some(id) = &auth.account_id {
            request.headers_mut().insert(
                "chatgpt-account-id",
                id.parse().map_err(|_| {
                    Failure::new(FailureKind::Rejected, "invalid ChatGPT account header")
                })?,
            );
        }
        let result = timeout(CONNECT_TIMEOUT, connect_async(request))
            .await
            .map_err(|_| {
                Failure::new(
                    FailureKind::ConnectTimeout,
                    "WebSocket connection timed out",
                )
            })?;
        match result {
            Ok((socket, headers)) => {
                trace.record_headers(headers.headers());
                *cached = Some(ConnectedSocket {
                    socket,
                    auth: auth_key,
                });
            }
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                trace.record_headers(response.headers());
                let payload = response
                    .body()
                    .as_ref()
                    .and_then(|body| serde_json::from_slice::<Value>(body).ok());
                return Err(status_failure(
                    response.status(),
                    payload.as_ref(),
                    response.headers(),
                    true,
                ));
            }
            Err(tokio_tungstenite::tungstenite::Error::Protocol(error)) => {
                return Err(Failure::new(FailureKind::Upgrade, error.to_string()));
            }
            Err(error) => return Err(Failure::new(FailureKind::Connect, error.to_string())),
        }
    }

    let socket = &mut cached.as_mut().expect("connected socket").socket;
    let mut input = payload.clone();
    input["type"] = Value::String("response.create".into());
    write_ws(socket, Message::Text(input.to_string().into())).await?;
    let mut output = ResponseItems::default();
    let mut activity = Instant::now() + idle;
    let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut pong = None;
    loop {
        tokio::select! {
            _ = sleep_until(activity) => {
                return Err(Failure::new(FailureKind::Idle, "WebSocket idle waiting for the next response event"));
            }
            _ = wait_pong(pong) => {
                return Err(Failure::new(FailureKind::Lost, "WebSocket did not answer the heartbeat"));
            }
            _ = ping.tick(), if pong.is_none() => {
                write_ws(socket, Message::Ping(b"cachat".to_vec().into())).await?;
                pong = Some(Instant::now() + PONG_TIMEOUT);
            }
            frame = socket.next() => {
                match frame {
                    Some(Ok(Message::Text(data))) => {
                        activity = Instant::now() + idle;
                        if let Some(response) = response_event(&data, trace, &mut output, notify)? {
                            return Ok(response);
                        }
                    }
                    Some(Ok(Message::Pong(data))) if data.as_ref() == b"cachat" => pong = None,
                    Some(Ok(Message::Ping(_))) => {
                        // Tungstenite queues the Pong when reading Ping. Flush it promptly.
                        timeout(CONNECT_TIMEOUT, socket.flush()).await
                            .map_err(|_| Failure::new(FailureKind::Lost, "WebSocket Pong write timed out"))?
                            .map_err(|e| Failure::new(FailureKind::Lost, e.to_string()))?;
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let detail = frame.map(|f| format!("{} {}", f.code, f.reason)).unwrap_or_default();
                        return Err(Failure::new(FailureKind::Lost, format!("WebSocket closed before completion {detail}")));
                    }
                    Some(Ok(Message::Binary(_))) => return Err(Failure::new(FailureKind::Upgrade, "unexpected binary WebSocket response")),
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Err(Failure::new(FailureKind::Lost, error.to_string())),
                    None => return Err(Failure::new(FailureKind::Lost, "WebSocket ended before completion")),
                }
            }
        }
    }
}

async fn wait_pong(pong: Option<Instant>) {
    if let Some(deadline) = pong {
        sleep_until(deadline).await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn write_ws(socket: &mut Socket, message: Message) -> std::result::Result<(), Failure> {
    timeout(CONNECT_TIMEOUT, socket.send(message))
        .await
        .map_err(|_| Failure::new(FailureKind::Lost, "WebSocket frame send timed out"))?
        .map_err(|e| Failure::new(FailureKind::Lost, e.to_string()))
}

async fn sse(
    http: &reqwest::Client,
    url: &Url,
    session_id: &str,
    auth: &Credentials,
    payload: &Value,
    idle: Duration,
    trace: &mut Trace,
    notify: &mut impl FnMut(&Value) -> io::Result<()>,
) -> std::result::Result<ChatResponse, Failure> {
    let mut request = http
        .post(url.clone())
        .bearer_auth(&auth.access_token)
        .header("originator", "codex_cli_rs")
        .header("Accept", "text/event-stream")
        .header("session_id", session_id)
        .json(payload);
    if let Some(id) = &auth.account_id {
        request = request.header("ChatGPT-Account-ID", id);
    }
    let response = timeout(idle, request.send())
        .await
        .map_err(|_| {
            Failure::new(
                FailureKind::Idle,
                "HTTPS stream idle waiting for response headers",
            )
        })?
        .map_err(|error| {
            let kind = if error.is_connect() && error.is_timeout() {
                FailureKind::ConnectTimeout
            } else if error.is_connect() {
                FailureKind::Connect
            } else {
                FailureKind::Lost
            };
            Failure::new(kind, error.without_url().to_string())
        })?;
    trace.record_headers(response.headers());
    let status = response.status();
    if !status.is_success() {
        let headers = response.headers().clone();
        let payload = timeout(CONNECT_TIMEOUT, response.json::<Value>())
            .await
            .ok()
            .and_then(|r| r.ok());
        return Err(status_failure(status, payload.as_ref(), &headers, false));
    }
    let mut events = response.bytes_stream().eventsource();
    let mut output = ResponseItems::default();
    loop {
        match timeout(idle, events.next()).await {
            Ok(Some(Ok(event))) => {
                if event.data.trim() == "[DONE]" {
                    break;
                }
                if let Some(response) = response_event(&event.data, trace, &mut output, notify)? {
                    return Ok(response);
                }
            }
            Ok(Some(Err(error))) => return Err(Failure::new(FailureKind::Lost, error.to_string())),
            Ok(None) => break,
            Err(_) => {
                return Err(Failure::new(
                    FailureKind::Idle,
                    "HTTPS stream idle waiting for the next response event",
                ));
            }
        }
    }
    Err(Failure::new(
        FailureKind::Lost,
        "HTTPS stream ended before completion",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_policy_distinguishes_transport_quota_and_terminal_errors() {
        assert_eq!(
            recovery(Wire::WebSocket, FailureKind::Upgrade, 0),
            Recovery::Fallback
        );
        assert_eq!(
            recovery(Wire::WebSocket, FailureKind::Idle, 0),
            Recovery::Retry
        );
        assert_eq!(
            recovery(Wire::WebSocket, FailureKind::Idle, STREAM_RETRIES),
            Recovery::Fallback
        );
        assert_eq!(
            recovery(Wire::Sse, FailureKind::Idle, STREAM_RETRIES),
            Recovery::Stop
        );
        assert_eq!(
            recovery(Wire::WebSocket, FailureKind::RateLimited, STREAM_RETRIES),
            Recovery::Stop
        );
        let quota = serde_json::json!({"error":{"code":"insufficient_quota"}});
        let failure = status_failure(
            StatusCode::TOO_MANY_REQUESTS,
            Some(&quota),
            &HeaderMap::new(),
            false,
        );
        assert_eq!(failure.kind, FailureKind::Rejected);
        let limit = serde_json::json!({"detail":{"type":"usage_limit_reached"}});
        assert_eq!(
            status_failure(
                StatusCode::TOO_MANY_REQUESTS,
                Some(&limit),
                &HeaderMap::new(),
                false
            )
            .kind,
            FailureKind::Rejected
        );
        let limited = serde_json::json!({"type":"error","error":{"code":"rate_limit_exceeded"},"headers":{"Retry-After":"7"}});
        assert_eq!(
            stream_failure(&limited).unwrap().retry_after,
            Some(Duration::from_secs(7))
        );
    }

    #[test]
    fn websocket_carries_speed_on_each_turn_of_the_same_connection() {
        use super::super::{ChatModel, ChatRequest, ChatTools, SpeedMode};
        use serde_json::json;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!(
            "http://{}/responses",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut socket = tokio_tungstenite::tungstenite::accept(socket).unwrap();
            for (requested, served) in [
                (None, "default"),
                (Some("priority"), "priority"),
                (Some("ultrafast"), "ultrafast"),
                (None, "default"),
            ] {
                let frame = socket.read().unwrap();
                let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                assert_eq!(body["type"], "response.create");
                assert_eq!(body.get("service_tier").and_then(Value::as_str), requested);
                socket.send(Message::Text(json!({"type":"response.completed","response":{"id":"fixture","service_tier":served}}).to_string().into())).unwrap();
            }
        });
        let auth = crate::remote::chat_login(br#"{"tokens":{"access_token":"test"}}"#, None)
            .unwrap()
            .0;
        let mut socket = None;
        let transport = Transport::new().unwrap();
        let model = ChatModel::from_catalog(
            &json!({"slug":"fixture","service_tiers":[{"id":"priority"},{"id":"ultrafast"}]}),
        )
        .unwrap();
        for (speed, served) in [
            (SpeedMode::Standard, "default"),
            (SpeedMode::Fast, "priority"),
            (SpeedMode::Ultrafast, "ultrafast"),
            (SpeedMode::Standard, "default"),
        ] {
            let payload = ChatRequest {
                session_id: "session",
                model: &model,
                effort: None,
                summary: None,
                speed,
                input: &[],
                tools: ChatTools::NONE,
            }
            .payload();
            let result = transport
                .runtime
                .block_on(websocket(
                    &mut socket,
                    &url,
                    "session",
                    &auth,
                    &payload,
                    Duration::from_secs(5),
                    &mut Trace::default(),
                    &mut |_| Ok(()),
                ))
                .unwrap();
            assert_eq!(result.service_tier.as_deref(), Some(served));
        }
        server.join().unwrap();
    }

    #[test]
    fn sse_posts_selected_tier_and_reports_backend_downgrade() {
        use super::super::{ChatModel, ChatRequest, ChatTools, SpeedMode};
        use serde_json::json;
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!(
            "http://{}/responses",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut length = None;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut body = vec![0; length.unwrap()];
            reader.read_exact(&mut body).unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["service_tier"], "ultrafast");
            assert!(body.get("type").is_none());
            let response = "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"fixture\",\"service_tier\":\"default\"}}\n\n";
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
        });
        let auth = crate::remote::chat_login(br#"{"tokens":{"access_token":"test"}}"#, None)
            .unwrap()
            .0;
        let transport = Transport::new().unwrap();
        let model = ChatModel::from_catalog(
            &json!({"slug":"fixture","service_tiers":[{"id":"ultrafast"}]}),
        )
        .unwrap();
        let payload = ChatRequest {
            session_id: "session",
            model: &model,
            effort: None,
            summary: None,
            speed: SpeedMode::Ultrafast,
            input: &[],
            tools: ChatTools::NONE,
        }
        .payload();
        let result = transport
            .runtime
            .block_on(sse(
                &transport.http,
                &url,
                "session",
                &auth,
                &payload,
                Duration::from_secs(5),
                &mut Trace::default(),
                &mut |_| Ok(()),
            ))
            .unwrap();
        assert_eq!(result.service_tier.as_deref(), Some("default"));
        server.join().unwrap();
    }

    #[test]
    fn sse_timeout_tracks_the_next_event_separately_from_connecting() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!(
            "http://{}/responses",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nx-request-id: fixture\r\n\r\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"r\"}}}}\n\n").unwrap();
            std::thread::sleep(Duration::from_millis(155));
        });
        let auth = crate::remote::chat_login(br#"{"tokens":{"access_token":"test"}}"#, None)
            .unwrap()
            .0;
        let transport = Transport::new().unwrap();
        let mut trace = Trace::default();
        let response = transport.runtime.block_on(sse(
            &transport.http,
            &url,
            "test",
            &auth,
            &serde_json::json!({}),
            Duration::from_millis(80),
            &mut trace,
            &mut |_| Ok(()),
        ));
        assert!(matches!(response, Err(failure) if failure.kind == FailureKind::Idle));
        assert_eq!(trace.request_id.as_deref(), Some("fixture"));
        assert_eq!(trace.response_id.as_deref(), Some("r"));
        server.join().unwrap();
    }
}
