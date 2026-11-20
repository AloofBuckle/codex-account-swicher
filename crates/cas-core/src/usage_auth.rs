//! Optional, read-only request authentication evidence from Codex's logs DB.
//!
//! Codex JSONL token_usage_record does not persist the authentication mode.
//! In some Codex versions, logs_2.sqlite includes an auth_mode tag for the
//! actual /responses request. Only that explicit request evidence can opt a
//! response into API-key reference pricing. Missing, mixed, or unrelated logs
//! must never be interpreted as evidence of API-key usage.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::Path;

// Log samples precede the corresponding response's token_usage_record, but a
// model response can take a while. Prefer missing an API-key request to
// misclassifying an unrelated request.
const MAX_AUTH_SAMPLE_AGE_SECONDS: i64 = 30 * 60;
const MAX_CLOCK_SKEW_SECONDS: i64 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ObservedAuth {
    ApiKey,
    Other,
}

type RequestKey = (String, String, String);

#[derive(Clone, Copy, Debug)]
struct AuthObservation {
    seconds: i64,
    mode: ObservedAuth,
}

#[derive(Debug, Default)]
pub(crate) struct RequestAuthEvidence {
    observations: HashMap<RequestKey, Vec<AuthObservation>>,
}

impl RequestAuthEvidence {
    /// Use only request-level logs from the local Codex home. Never inspect
    /// auth.json: the active credential says nothing about historical turns.
    pub(crate) fn read(codex_home: &Path) -> std::result::Result<Self, String> {
        let path = codex_home.join("logs_2.sqlite");
        if !path.exists() {
            return Ok(Self::default());
        }
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let mut query = conn
            .prepare(
                "SELECT ts, feedback_log_body FROM logs \
                 WHERE target = 'feedback_tags' \
                 AND feedback_log_body LIKE '%run_sampling_request%' \
                 AND feedback_log_body LIKE '%auth_mode%'",
            )
            .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
        let rows = query
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| format!("cannot query {}: {error}", path.display()))?;
        let mut result = Self::default();
        for row in rows {
            let (seconds, body) =
                row.map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
            if let Some((key, mode)) = parse_request_auth(&body) {
                result
                    .observations
                    .entry(key)
                    .or_default()
                    .push(AuthObservation { seconds, mode });
            }
        }
        Ok(result)
    }

    /// True only if a matching turn/model has an actual /responses request
    /// authenticated as ApiKey, and NO conflicting ChatGPT or other auth
    /// observation anywhere in that turn/model. Telemetry's coarse ApiKey
    /// category can also include Bedrock, so require an OpenAI-compatible
    /// /responses endpoint as part of the same log record.
    pub(crate) fn proves_api_key(
        &self,
        thread_id: &str,
        turn_id: &str,
        model: &str,
        response_timestamp: Option<&str>,
    ) -> bool {
        let Some(response_seconds) = response_timestamp
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .map(|timestamp| timestamp.with_timezone(&Utc).timestamp())
        else {
            return false;
        };
        let key = (thread_id.to_owned(), turn_id.to_owned(), model.to_owned());
        let Some(samples) = self.observations.get(&key) else {
            return false;
        };
        // Mixed authentication in one turn cannot be matched to an individual
        // response without a response_id in the logs. Fail closed.
        !samples
            .iter()
            .any(|sample| sample.mode == ObservedAuth::Other)
            && samples.iter().any(|sample| {
                sample.mode == ObservedAuth::ApiKey
                    && response_seconds - sample.seconds >= -MAX_CLOCK_SKEW_SECONDS
                    && response_seconds - sample.seconds <= MAX_AUTH_SAMPLE_AGE_SECONDS
            })
    }
}

fn value_after<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
    let (_, tail) = text.split_once(needle)?;
    let end = tail.find(|c: char| c == ' ' || c == '}' || c == ':' || c == '"')?;
    let value = &tail[..end];
    (!value.is_empty()).then_some(value)
}

fn parse_request_auth(body: &str) -> Option<(RequestKey, ObservedAuth)> {
    let thread = value_after(body, "session_loop{thread_id=")?;
    let (_, request) = body.split_once("run_sampling_request{turn_id=")?;
    let turn = request.split(|c: char| c == ' ' || c == '}').next()?;
    let model = value_after(request, "model=")?;
    if turn.is_empty() || model.is_empty() {
        return None;
    }

    // Session-level auth tags or model-list requests must not classify actual
    // usage. The request must have an endpoint-specific auth_mode and the
    // native /responses path in the same trace.
    if !body.contains("api.path=\"/responses\"") || !body.contains("auth_header_attached=true") {
        return None;
    }
    let api = body.contains("auth_mode=\"ApiKey\"");
    let other = body.contains("auth_mode=\"Chatgpt\"")
        || body.contains("auth_mode=\"ChatgptAuthTokens\"")
        || body.contains("auth_mode=\"Headers\"")
        || body.contains("auth_mode=\"AgentIdentity\"")
        || body.contains("auth_mode=\"PersonalAccessToken\"")
        || body.contains("auth_mode=\"BedrockApiKey\"")
        || body.contains("auth_mode=\"BedrockAccessKeys\"")
        || body.contains("auth_mode=Some(Chatgpt)")
        || body.contains("auth_mode=Some(ChatgptAuthTokens)")
        || body.contains("auth_mode=Some(Headers)")
        || body.contains("auth_mode=Some(AgentIdentity)")
        || body.contains("auth_mode=Some(PersonalAccessToken)");
    // A failed authentication attempt is not evidence that the eventual
    // completed response used that credential.
    let api_succeeded = !body.contains("auth_error=\"") || body.contains("auth_error=\"\"");
    let mode = match (api, other) {
        (true, false) if api_succeeded => ObservedAuth::ApiKey,
        (true, _) | (false, true) => ObservedAuth::Other,
        (false, false) => return None,
    };
    Some(((thread.to_owned(), turn.to_owned(), model.to_owned()), mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(mode: &str, path: &str, thread: &str, turn: &str, model: &str) -> String {
        format!(
            "session_loop{{thread_id={thread}}}:turn:run_sampling_request{{turn_id={turn} model={model}}}:\
             endpoint_session.execute_with{{api.path=\"{path}\"}}: \
             endpoint=\"{path}\" auth_header_attached=true auth_mode=\"{mode}\" auth_error=\"\""
        )
    }

    #[test]
    fn requires_exact_request_endpoint_and_auth_mode() {
        assert!(
            parse_request_auth(&request(
                "ApiKey",
                "/responses",
                "one",
                "turn",
                "gpt-6.1-sol"
            ))
            .is_some()
        );
        assert!(
            parse_request_auth(&request("ApiKey", "/models", "one", "turn", "gpt-6.1-sol"))
                .is_none()
        );
        assert!(parse_request_auth(
            "session_loop{thread_id=one}:run_sampling_request{turn_id=turn model=gpt-6.1-sol}:auth_mode=Some(ApiKey)"
        )
        .is_none());
        assert!(
            parse_request_auth("list_models:endpoint=\"/responses\" auth_mode=\"ApiKey\"")
                .is_none()
        );
    }

    #[test]
    fn evidence_is_exact_to_thread_turn_model_and_time_and_rejects_conflicts() {
        let mut evidence = RequestAuthEvidence::default();
        let key = ("thread".into(), "turn".into(), "gpt-6.1-sol".into());
        let time = DateTime::parse_from_rfc3339("2026-10-20T03:00:00Z")
            .unwrap()
            .timestamp();
        evidence.observations.insert(
            key.clone(),
            vec![AuthObservation {
                seconds: time,
                mode: ObservedAuth::ApiKey,
            }],
        );
        let stamp = Some("2026-10-20T03:00:20Z");
        assert!(evidence.proves_api_key("thread", "turn", "gpt-6.1-sol", stamp));
        assert!(!evidence.proves_api_key("thread", "other", "gpt-6.1-sol", stamp));
        assert!(!evidence.proves_api_key("thread", "turn", "gpt-6-astra", stamp));
        assert!(!evidence.proves_api_key(
            "thread",
            "turn",
            "gpt-6.1-sol",
            Some("2026-10-20T05:00:00Z")
        ));
        assert!(!evidence.proves_api_key("thread", "turn", "gpt-6.1-sol", None));
        evidence
            .observations
            .get_mut(&key)
            .unwrap()
            .push(AuthObservation {
                seconds: time + 1,
                mode: ObservedAuth::Other,
            });
        assert!(!evidence.proves_api_key("thread", "turn", "gpt-6.1-sol", stamp));
    }

    #[test]
    fn rejected_auth_and_conflicting_tags_cannot_prove_api_key_billing() {
        let succeeded = request("ApiKey", "/responses", "one", "turn", "gpt-6.1-sol");
        let failed = succeeded.replace("auth_error=\"\"", "auth_error=\"401\"");
        assert!(matches!(
            parse_request_auth(&failed),
            Some((_, ObservedAuth::Other))
        ));
        let missing_header =
            succeeded.replace("auth_header_attached=true", "auth_header_attached=false");
        assert!(parse_request_auth(&missing_header).is_none());
        let conflicted = format!("{succeeded} auth_mode=Some(Chatgpt)");
        assert!(matches!(
            parse_request_auth(&conflicted),
            Some((_, ObservedAuth::Other))
        ));
    }

    #[test]
    fn reads_sqlite_in_read_only_mode_and_missing_database_defaults_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs_2.sqlite");
        let empty = RequestAuthEvidence::read(dir.path()).unwrap();
        assert!(empty.observations.is_empty());

        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE logs (ts INTEGER NOT NULL, target TEXT NOT NULL, \
             feedback_log_body TEXT)",
        )
        .unwrap();
        let stamp = "2026-10-20T03:00:20Z";
        let time = DateTime::parse_from_rfc3339(stamp).unwrap().timestamp();
        conn.execute(
            "INSERT INTO logs (ts, target, feedback_log_body) VALUES (?1, 'feedback_tags', ?2)",
            rusqlite::params![
                time - 1,
                request("ApiKey", "/responses", "thread", "turn", "gpt-6.1-sol")
            ],
        )
        .unwrap();
        drop(conn);
        let loaded = RequestAuthEvidence::read(dir.path()).unwrap();
        assert!(loaded.proves_api_key("thread", "turn", "gpt-6.1-sol", Some(stamp)));
    }
}
