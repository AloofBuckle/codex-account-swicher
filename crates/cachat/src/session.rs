use crate::tui::PartialReply;
use crate::{compose::image_tag, usage::Usage};
use atomic_write_file::AtomicWriteFile;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use cas_core::chat::{ChatModel, ChatResponse, ChatStatus, ChatTools, SpeedMode, StreamFailure};
use chrono::{SecondsFormat, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;
use uuid::Uuid;

const STANDALONE_IMAGE_ITEM: &str = "standalone_image_item";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SessionInfo {
    pub id: Uuid,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub service_tier: SpeedMode,
    #[serde(flatten)]
    pub tools: ChatTools,
    pub updated_at: String,
}

pub struct Store {
    root: PathBuf,
}

pub struct Session {
    pub info: SessionInfo,
    dir: PathBuf,
    log: File,
    ordinal: u64,
    usage: Map<String, Value>,
    pub last_usage: Option<Usage>,
    pub context: Vec<Value>,
    pub recent: Vec<(String, String)>,
}

pub struct Turn {
    pub id: Uuid,
    pub speed: Option<SpeedMode>,
    began: i64,
    clock: Instant,
    user: Option<Value>,
    standalone_image: bool,
}

impl Turn {
    fn item_type(&self) -> &'static str {
        if self.standalone_image {
            STANDALONE_IMAGE_ITEM
        } else {
            "response_item"
        }
    }
}

impl Store {
    pub fn new(chat_home: &Path) -> io::Result<Self> {
        let root = chat_home.join("sessions");
        private_dir(&root)?;
        Ok(Self { root })
    }

    pub fn list(&self) -> io::Result<Vec<SessionInfo>> {
        let mut sessions = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Ok(id) = entry.file_name().to_string_lossy().parse::<Uuid>() else {
                continue;
            };
            if let Ok(info) = read_info(&entry.path(), id) {
                sessions.push(info);
            }
        }
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(sessions)
    }

    pub fn create(
        &self,
        title: String,
        model: Option<&ChatModel>,
        effort: Option<String>,
        summary: Option<String>,
        speed: SpeedMode,
        tools: ChatTools,
    ) -> io::Result<Session> {
        let info = SessionInfo {
            id: Uuid::new_v4(),
            title,
            model: model.map(|model| model.id.clone()),
            effort,
            summary,
            service_tier: speed,
            tools,
            updated_at: timestamp(),
        };
        let dir = self.root.join(info.id.to_string());
        private_dir(&dir)?;
        let log = open_log(&dir, true)?;
        let mut session = Session {
            info,
            dir,
            log,
            ordinal: 0,
            usage: Map::new(),
            last_usage: None,
            context: vec![],
            recent: vec![],
        };
        let stamp = timestamp();
        let id = session.info.id;
        session.append(vec![(
            "session_meta",
            json!({
                "session_id":id,"id":id,"timestamp":stamp,"cwd":std::env::current_dir()?,
                "originator":"cachat","cli_version":crate::VERSION,"source":"cli",
                "model_provider":"openai","context_window":model.and_then(|model| model.context_window),
            }),
        )])?;
        session.save_info()?;
        Ok(session)
    }

    pub fn open(&self, id: Uuid) -> io::Result<Session> {
        let dir = self.root.join(id.to_string());
        if !fs::symlink_metadata(&dir)?.is_dir() {
            return Err(io::Error::other("session path is not a directory"));
        }
        let info = read_info(&dir, id)?;
        let log = open_log(&dir, false)?;
        let mut session = Session {
            info,
            dir,
            log,
            ordinal: 0,
            usage: Map::new(),
            last_usage: None,
            context: vec![],
            recent: vec![],
        };
        session.restore()?;
        Ok(session)
    }

    pub fn delete(&self, id: Uuid) -> io::Result<()> {
        let dir = self.root.join(id.to_string());
        let metadata = fs::symlink_metadata(&dir)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(io::Error::other("session path is not a directory"));
        }

        // Take the same lock used by `open` before removing the directory so a
        // session opened by another cachat process cannot be deleted underneath it.
        let log = open_log(&dir, false)?;
        drop(log);
        fs::remove_dir_all(dir)
    }
}

impl Session {
    fn restore(&mut self) -> io::Result<()> {
        let mut reader = BufReader::new(open_private(&self.dir.join("rollout.jsonl"), false)?);
        let mut bytes = Vec::new();
        let mut offset = 0;
        let mut pending = None::<Vec<Value>>;
        let mut standalone_image = false;
        let mut replacement = None;
        let mut turn_usage = None;
        loop {
            bytes.clear();
            let len = reader.read_until(b'\n', &mut bytes)?;
            if len == 0 {
                break;
            }
            if bytes.last() != Some(&b'\n') {
                self.log.set_len(offset)?;
                break;
            }
            offset += len as u64;
            let row: Value = serde_json::from_slice(&bytes)?;
            self.ordinal = row["ordinal"]
                .as_u64()
                .map(|n| n.saturating_add(1))
                .unwrap_or(self.ordinal + 1)
                .max(self.ordinal);
            let payload = &row["payload"];
            match row["type"].as_str() {
                Some("event_msg") => match payload["type"].as_str() {
                    Some("task_started") => {
                        pending = Some(Vec::new());
                        standalone_image = false;
                        replacement = None;
                        turn_usage = None;
                    }
                    Some("task_complete") => {
                        self.last_usage = turn_usage.take();
                        if let Some(items) = pending.take() {
                            self.record_completed(items, replacement.take(), standalone_image);
                        }
                    }
                    Some("turn_aborted") => {
                        self.last_usage = turn_usage.take();
                        if let Some(items) = pending.take() {
                            self.record_interrupted(
                                &items,
                                payload["partial_reply"].as_str(),
                                payload["error_message"].as_str(),
                            );
                        }
                        replacement = None;
                    }
                    _ => {}
                },
                Some(kind @ ("response_item" | STANDALONE_IMAGE_ITEM)) => {
                    if let Some(items) = &mut pending {
                        standalone_image |= kind == STANDALONE_IMAGE_ITEM;
                        items.push(payload.clone());
                    }
                }
                Some("compacted") => {
                    replacement = payload["replacement_history"].as_array().cloned()
                }
                Some("token_usage_record") => {
                    turn_usage = Some(Usage::from_response(
                        payload.get("responses_usage"),
                        payload.get("tool_usage"),
                    ));
                    if let Some(total) = payload["thread_token_usage"].as_object() {
                        self.usage = total.clone();
                    } else {
                        add_usage(&mut self.usage, &payload["usage"]);
                    }
                }
                _ => {}
            }
        }
        if let Some(items) = pending {
            self.record_interrupted(&items, None, None);
        }
        Ok(())
    }

    pub fn rename(&mut self, title: String) -> io::Result<()> {
        self.info.title = title;
        self.save_info()
    }

    pub fn settings(
        &mut self,
        model: &ChatModel,
        effort: Option<&str>,
        summary: Option<&str>,
        speed: SpeedMode,
    ) -> io::Result<()> {
        self.info.model = Some(model.id.clone());
        self.info.effort = effort.map(str::to_owned);
        self.info.summary = summary.map(str::to_owned);
        self.info.service_tier = speed;
        self.save_info()
    }

    pub fn set_tool_modes(&mut self, tools: ChatTools) -> io::Result<()> {
        let previous = self.info.tools;
        self.info.tools = tools;
        if let Err(error) = self.save_info() {
            self.info.tools = previous;
            return Err(error);
        }
        Ok(())
    }

    fn save_info(&mut self) -> io::Result<()> {
        self.info.updated_at = timestamp();
        let mut options = AtomicWriteFile::options();
        options.mode(0o600);
        let mut file = options.open(self.dir.join("session.json"))?;
        serde_json::to_writer_pretty(&mut file, &self.info)?;
        file.commit()
    }

    pub fn begin(
        &mut self,
        user: Option<Value>,
        model: Option<&ChatModel>,
        effort: Option<&str>,
        summary: Option<&str>,
        speed: SpeedMode,
    ) -> io::Result<Turn> {
        let turn = Turn {
            id: Uuid::new_v4(),
            began: Utc::now().timestamp(),
            clock: Instant::now(),
            user,
            standalone_image: model.is_none(),
            speed: model.map(|_| speed),
        };
        let id = turn.id;
        let model_id = model.map(|model| model.id.as_str());
        let context_window = model.and_then(|model| model.context_window);
        let tier = turn.speed.and_then(SpeedMode::wire_value);
        let mut entries = vec![
            (
                "event_msg",
                json!({"type":"task_started","turn_id":id,"root_turn_id":id,
                "started_at":turn.began,"model_context_window":context_window}),
            ),
            (
                "turn_context",
                json!({"turn_id":id,"root_turn_id":id,"model":model_id,"effort":effort,
                "cwd":std::env::current_dir()?,"approval_policy":"never","approvals_reviewer":"user",
                "sandbox_policy":{"type":"read-only"},"summary":summary.unwrap_or("none"),"service_tier":tier}),
            ),
            (
                "event_msg",
                json!({"type":"thread_settings_applied","thread_settings":{"model":model_id,"service_tier":tier}}),
            ),
        ];
        if let Some(user) = &turn.user {
            entries.push((turn.item_type(), user.clone()));
            if let Some(item) = transcript_item(user, id) {
                entries.push(("event_msg", self.item_completed(&turn, item)));
            }
        }
        self.append(entries)?;
        Ok(turn)
    }

    pub fn record_stream_failure(
        &self,
        turn: &Turn,
        failure: &StreamFailure,
        partial: &PartialReply,
    ) -> io::Result<()> {
        self.append_stream_error(
            json!({"timestamp":timestamp(),"turn_id":turn.id,"failure":failure,"partial":partial}),
        )
    }

    fn append_stream_error(&self, entry: Value) -> io::Result<()> {
        let path = self.dir.join("stream-errors.log");
        match fs::symlink_metadata(&path) {
            Ok(metadata) if !metadata.is_file() => {
                return Err(io::Error::other("stream error log must be a regular file"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?;
        let mut row = serde_json::to_vec(&entry)?;
        row.push(b'\n');
        file.write_all(&row)?;
        file.sync_data()
    }

    pub fn abort(
        &mut self,
        turn: Turn,
        partial: Option<&str>,
        error: Option<&str>,
    ) -> io::Result<()> {
        let mut event = turn_event(&turn, "turn_aborted", None, None);
        if let Some(text) = partial.filter(|text| !text.is_empty()) {
            event["partial_reply"] = json!(text);
        }
        if let Some(reason) = error {
            event["error_message"] = json!(reason);
        }
        self.append(vec![("event_msg", event)])?;
        self.record_interrupted(turn.user.as_slice(), partial, error);
        self.last_usage = None;
        Ok(())
    }

    pub fn finish(
        &mut self,
        turn: Turn,
        response: ChatResponse,
        first_text_ms: Option<u64>,
        partial: Option<&str>,
    ) -> io::Result<()> {
        let complete = !matches!(response.status, ChatStatus::Failed(_));
        let mut entries = Vec::new();
        for item in &response.output {
            entries.push((turn.item_type(), item.clone()));
            if let Some(item) = transcript_item(item, Uuid::new_v4()) {
                entries.push(("event_msg", self.item_completed(&turn, item)));
            }
        }
        let mut total = self.usage.clone();
        if let Some(usage) = &response.usage {
            let normalized = codex_usage(usage);
            add_usage(&mut total, &normalized);
            entries.push((
                "token_usage_record",
                json!({
                    "thread_id":self.info.id, "session_id":self.info.id, "turn_id":turn.id,
                    "root_turn_id":turn.id,"response_id":response.id,"usage":normalized,
                    "turn_token_usage":normalized,"thread_token_usage":total,
                    "tool_usage":response.tool_usage, "responses_usage":usage,
                    "requested_service_tier":turn.speed.and_then(SpeedMode::wire_value),
                    "service_tier":response.service_tier,
                }),
            ));
        }
        let replacement = if complete {
            response
                .output
                .iter()
                .rposition(is_compaction)
                .map(|i| response.output[i..].to_vec())
        } else {
            None
        };
        if let Some(history) = &replacement {
            entries.push((
                "compacted",
                json!({"message":"","replacement_history":history,
                "compaction_response_id":response.id}),
            ));
        }
        let last_message = response
            .output
            .iter()
            .rev()
            .find_map(|x| (x["role"] == "assistant").then(|| message_text(x)));
        let mut event = turn_event(
            &turn,
            if complete {
                "task_complete"
            } else {
                "turn_aborted"
            },
            last_message,
            first_text_ms,
        );
        if let Some(speed) = turn.speed {
            event["requested_service_tier"] = json!(speed.wire_value());
            event["service_tier"] = json!(response.service_tier);
        }
        let failure = match &response.status {
            ChatStatus::Failed(reason) => Some(reason.as_str()),
            _ => None,
        };
        if let Some(failure) = failure {
            event["error_message"] = json!(failure);
            if let Some(text) = partial.filter(|text| !text.is_empty()) {
                event["partial_reply"] = json!(text);
            }
        }
        entries.push(("event_msg", event));
        self.append(entries)?;
        self.last_usage = response
            .usage
            .as_ref()
            .map(|usage| Usage::from_response(Some(usage), response.tool_usage.as_ref()));
        self.usage = total;
        let items = turn
            .user
            .into_iter()
            .chain(response.output)
            .collect::<Vec<_>>();
        if complete {
            self.record_completed(items, replacement, turn.standalone_image);
        } else {
            self.record_interrupted(&items, partial, failure);
        }
        self.save_info()
    }

    fn record_interrupted(&mut self, items: &[Value], partial: Option<&str>, error: Option<&str>) {
        for item in items.iter().filter(|item| item["role"] == "user") {
            let text = message_text(item);
            if !text.is_empty() {
                self.recent.push(("interrupted_user".into(), text));
            }
        }
        let fallback = items
            .iter()
            .filter(|item| item["role"] == "assistant")
            .map(message_text)
            .collect::<Vec<_>>()
            .join("\n");
        let reply = partial.filter(|text| !text.is_empty()).unwrap_or(&fallback);
        if !reply.is_empty() {
            self.recent.push(("partial_reply".into(), reply.into()));
        }
        if let Some(error) = error {
            self.recent.push(("stream_error".into(), error.into()));
        }
        self.record_recent(&[]);
    }

    fn item_completed(&self, turn: &Turn, item: Value) -> Value {
        json!({"type":"item_completed","thread_id":self.info.id,"turn_id":turn.id,
            "started_at_ms":turn.began.saturating_mul(1000),
            "completed_at_ms":Utc::now().timestamp_millis(),"item":item})
    }

    fn record_completed(
        &mut self,
        items: Vec<Value>,
        replacement: Option<Vec<Value>>,
        standalone_image: bool,
    ) {
        self.record_recent(&items);
        if !standalone_image {
            if let Some(history) = replacement {
                self.context = history;
            } else {
                self.context.extend(items);
            }
        }
    }

    fn record_recent(&mut self, items: &[Value]) {
        for item in items {
            if let Some(role @ ("user" | "assistant")) = item["role"].as_str() {
                let text = message_text(item);
                if !text.is_empty() {
                    self.recent.push((role.into(), text));
                }
            } else if item["type"] == "reasoning" {
                let text = summary_parts(item)
                    .map(|(_, text)| text)
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    self.recent.push(("summary".into(), text));
                }
            } else if item["type"] == "image_generation_call"
                && let Some(data) = item["result"].as_str()
                && let Ok(path) = self.save_base64(data)
            {
                self.recent
                    .push(("image".into(), path.display().to_string()));
            }
        }
        if self.recent.len() > 20 {
            self.recent.drain(..self.recent.len() - 20);
        }
    }

    pub fn save_attachment(&self, bytes: &[u8]) -> io::Result<PathBuf> {
        let (_, extension) =
            image_type(bytes).ok_or_else(|| io::Error::other("unsupported image format"))?;
        let dir = self.dir.join("attachments");
        private_dir(&dir)?;
        let path = dir.join(format!("{:x}.{extension}", Sha256::digest(bytes)));
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => return Ok(path),
            Ok(_) => return Err(io::Error::other("attachment path is not a regular file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut options = AtomicWriteFile::options();
        options.mode(0o600);
        let mut file = options.open(&path)?;
        file.write_all(bytes)?;
        file.commit()?;
        Ok(path)
    }

    pub fn save_base64(&self, image: &str) -> io::Result<PathBuf> {
        let bytes = STANDARD.decode(image).map_err(io::Error::other)?;
        self.save_attachment(&bytes)
    }

    fn append(&mut self, entries: Vec<(&str, Value)>) -> io::Result<()> {
        let original_len = self.log.metadata()?.len();
        let mut ordinal = self.ordinal;
        let result = (|| -> io::Result<()> {
            for (kind, payload) in entries {
                serde_json::to_writer(
                    &mut self.log,
                    &json!({"timestamp":timestamp(),
                    "ordinal":ordinal,"type":kind,"payload":payload}),
                )?;
                self.log.write_all(b"\n")?;
                ordinal += 1;
            }
            self.log.sync_data()
        })();
        if let Err(error) = result {
            self.log.set_len(original_len)?;
            return Err(error);
        }
        self.ordinal = ordinal;
        Ok(())
    }
}

fn turn_event(
    turn: &Turn,
    kind: &str,
    last_message: Option<String>,
    first_text_ms: Option<u64>,
) -> Value {
    let mut event = json!({"type":kind,"turn_id":turn.id,"root_turn_id":turn.id,
        "started_at":turn.began,"completed_at":Utc::now().timestamp(),"duration_ms":turn.clock.elapsed().as_millis()});
    if kind == "turn_aborted" {
        event["reason"] = json!("interrupted");
    } else {
        event["last_agent_message"] = json!(last_message);
        event["time_to_first_token_ms"] = json!(first_text_ms);
    }
    event
}

pub fn is_compaction(item: &Value) -> bool {
    item["type"] == "compaction"
        && item["encrypted_content"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
}

fn transcript_item(item: &Value, fallback_id: Uuid) -> Option<Value> {
    let id = item["id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| fallback_id.to_string());
    if is_compaction(item) {
        return Some(json!({"type":"ContextCompaction","id":id}));
    }
    if item["type"] == "reasoning" {
        let summaries: Vec<_> = summary_parts(item).map(|(_, text)| text).collect();
        return (!summaries.is_empty()).then(
            || json!({"type":"Reasoning","id":id,"summary_text":summaries,"raw_content":[]}),
        );
    }
    let parts = item["content"].as_array()?;
    match item["role"].as_str()? {
        "user" => {
            let content: Vec<_> = parts
                .iter()
                .filter_map(|part| match part["type"].as_str()? {
                    "input_text" => {
                        Some(json!({"type":"text","text":part["text"],"text_elements":[]}))
                    }
                    "input_image" => Some(json!({"type":"image","image_url":part["image_url"]})),
                    _ => None,
                })
                .collect();
            Some(json!({"type":"UserMessage","id":id,"client_id":null,"content":content}))
        }
        "assistant" => {
            let content: Vec<_> = parts
                .iter()
                .filter_map(|part| {
                    part["text"]
                        .as_str()
                        .or_else(|| part["refusal"].as_str())
                        .map(|text| json!({"type":"Text","text":text}))
                })
                .collect();
            let phase = if item["phase"] == "commentary" {
                "commentary"
            } else {
                "final_answer"
            };
            Some(json!({"type":"AgentMessage","id":id,"content":content,"phase":phase}))
        }
        _ => None,
    }
}

pub fn summary_parts(item: &Value) -> impl Iterator<Item = (u64, &str)> {
    item["summary"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, part)| {
            if part["type"] == "summary_text" {
                part["text"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .map(|text| (index as u64, text))
            } else {
                None
            }
        })
}

fn add_usage(total: &mut Map<String, Value>, usage: &Value) {
    if let Some(usage) = usage.as_object() {
        for (key, value) in usage {
            if let Some(value) = value.as_u64() {
                let sum = total
                    .get(key)
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .saturating_add(value);
                total.insert(key.clone(), json!(sum));
            }
        }
    }
}

fn codex_usage(usage: &Value) -> Value {
    let mut output = json!({"input_tokens":usage["input_tokens"],"output_tokens":usage["output_tokens"],
        "total_tokens":usage["total_tokens"],
        "cached_input_tokens":usage["input_tokens_details"]["cached_tokens"],
        "reasoning_output_tokens":usage["output_tokens_details"]["reasoning_tokens"]});
    if let Some(n) = usage["input_tokens_details"]["cache_write_tokens"].as_u64() {
        output["cache_write_input_tokens"] = json!(n);
    }
    output
}

pub fn message_text(item: &Value) -> String {
    if item["role"] == "user" {
        let mut text = String::new();
        let mut number = 0;
        for part in item["content"].as_array().into_iter().flatten() {
            if part["type"] == "input_image" {
                number += 1;
                text.push_str(&image_tag(number));
            } else if let Some(part) = part["text"].as_str() {
                text.push_str(part);
            }
        }
        return text;
    }
    item["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| {
            if part["type"] == "input_image" {
                Some("[image]")
            } else {
                part["text"].as_str().or_else(|| part["refusal"].as_str())
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn image_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(("image/webp", "webp"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else {
        None
    }
}

fn timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn private_dir(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(err)
            if err.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(path)?.is_dir() =>
        {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        }
        Err(err) => Err(err),
    }
}

fn read_info(dir: &Path, id: Uuid) -> io::Result<SessionInfo> {
    let info: SessionInfo =
        serde_json::from_reader(open_private(&dir.join("session.json"), false)?)?;
    if info.id != id {
        return Err(io::Error::other("session ID does not match"));
    }
    Ok(info)
}

fn open_private(path: &Path, write: bool) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("session file must be a regular file"));
    }
    OpenOptions::new().read(true).append(write).open(path)
}

fn open_log(dir: &Path, create: bool) -> io::Result<File> {
    let path = dir.join("rollout.jsonl");
    let log = if create {
        OpenOptions::new()
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
    } else {
        open_private(&path, true)?
    };
    FileExt::try_lock_exclusive(&log).map_err(|err| {
        if err.kind() == io::ErrorKind::WouldBlock {
            io::Error::other("session is open in another cachat process")
        } else {
            err
        }
    })?;
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cas_core::chat::ToolMode;
    use cas_core::{CasPaths, scan_codex_usage};
    use tempfile::tempdir;

    #[test]
    fn resumes_compacted_context_and_standalone_images_with_usage() {
        let dir = tempdir().unwrap();
        let paths = CasPaths::from_codex_home(dir.path().join("codex"));
        let store = Store::new(&paths.chat_home().unwrap()).unwrap();
        let model = ChatModel {
            id: "gpt-6.2-sol".into(),
            name: "Sol".into(),
            efforts: vec!["low".into()],
            default_effort: None,
            context_window: Some(872_000),
            max_output_tokens: None,
            supports_web_search: true,
            supports_reasoning_summary: true,
            summary_options: vec!["concise".into()],
            speed_modes: vec![SpeedMode::Fast, SpeedMode::Ultrafast],
        };
        let usage = json!({"input_tokens":100,"output_tokens":12,"total_tokens":112,
            "input_tokens_details":{"cached_tokens":40,"cache_write_tokens":25},
            "output_tokens_details":{"reasoning_tokens":2}});
        let response = |id: &str, output: Vec<Value>| ChatResponse {
            id: Some(id.into()),
            status: ChatStatus::Completed,
            output,
            usage: Some(usage.clone()),
            tool_usage: None,
            service_tier: Some("priority".into()),
        };
        let mut session = store
            .create(
                "Original".into(),
                Some(&model),
                Some("low".into()),
                Some("concise".into()),
                SpeedMode::Fast,
                ChatTools::default(),
            )
            .unwrap();
        let mut old_info = serde_json::to_value(&session.info).unwrap();
        assert_eq!(old_info["search_mode"], "optional");
        old_info.as_object_mut().unwrap().remove("draw_mode");
        old_info.as_object_mut().unwrap().remove("service_tier");
        let old_info: SessionInfo = serde_json::from_value(old_info).unwrap();
        assert_eq!(old_info.tools, ChatTools::default());
        assert_eq!(old_info.service_tier, SpeedMode::Standard);
        let id = session.info.id;
        assert!(store.open(id).is_err());
        let user = json!({"type":"message","role":"user","content":[{"type":"input_text","text":"remember"}]});
        let assistant = json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"ACK"}]});
        let turn = session
            .begin(
                Some(user),
                Some(&model),
                Some("low"),
                Some("concise"),
                SpeedMode::Fast,
            )
            .unwrap();
        let summary = json!({"type":"reasoning","summary":[{"type":"summary_text","text":"Saved summary"}],"encrypted_content":"opaque"});
        session
            .finish(
                turn,
                response("first", vec![summary, assistant]),
                Some(17),
                None,
            )
            .unwrap();
        let turn = session
            .begin(None, Some(&model), Some("low"), None, SpeedMode::Ultrafast)
            .unwrap();
        let compacted = json!({"type":"compaction","encrypted_content":"opaque"});
        session
            .finish(
                turn,
                response("second", vec![compacted.clone()]),
                None,
                None,
            )
            .unwrap();
        let prompt = json!({"type":"message","role":"user","content":[{"type":"input_text","text":"draw a circle"}]});
        let turn = session
            .begin(Some(prompt), None, None, None, SpeedMode::Standard)
            .unwrap();
        let image_turn_id = json!(turn.id);
        let image = json!({"type":"image_generation_call","status":"completed","result":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/l1sAAAAASUVORK5CYII="});
        session
            .finish(
                turn,
                ChatResponse {
                    id: None,
                    status: ChatStatus::Completed,
                    output: vec![image],
                    usage: None,
                    tool_usage: None,
                    service_tier: None,
                },
                None,
                None,
            )
            .unwrap();
        assert_eq!(session.context, vec![compacted.clone()]);
        session.rename("Renamed".into()).unwrap();
        let tools = ChatTools {
            search_mode: ToolMode::Disable,
            draw_mode: ToolMode::Optional,
        };
        session.set_tool_modes(tools).unwrap();
        let abandoned = json!({"type":"message","role":"user","content":[{"type":"input_text","text":"abandoned"}]});
        let _unfinished = session
            .begin(
                Some(abandoned),
                Some(&model),
                Some("low"),
                None,
                SpeedMode::Standard,
            )
            .unwrap();
        let log = session.dir.join("rollout.jsonl");
        session.log.write_all(br#"{"partial":"#).unwrap();
        drop(session);

        let session = store.open(id).unwrap();
        assert_eq!(session.info.title, "Renamed");
        assert_eq!(session.info.tools, tools);
        assert_eq!(session.info.summary.as_deref(), Some("concise"));
        assert_eq!(session.info.service_tier, SpeedMode::Fast);
        assert_eq!(session.context, vec![compacted]);
        assert_eq!(session.recent.last().unwrap().1, "abandoned");
        assert!(
            session
                .recent
                .iter()
                .any(|(role, text)| role == "user" && text == "draw a circle")
        );
        assert!(
            session
                .recent
                .iter()
                .any(|(role, path)| role == "image" && Path::new(path).is_file())
        );
        assert!(
            session
                .recent
                .iter()
                .any(|(role, text)| role == "assistant" && text == "ACK")
        );
        assert!(
            session
                .recent
                .iter()
                .any(|(role, text)| role == "summary" && text == "Saved summary")
        );
        assert_eq!(session.usage["input_tokens"], 200);
        let lines = fs::read_to_string(&log).unwrap();
        assert!(!lines.contains("partial"));
        let rows: Vec<Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(rows.iter().enumerate().all(|(i, row)| row["ordinal"] == i));
        assert!(rows.iter().any(|row| row["type"] == "turn_context"
            && row["payload"]["turn_id"] == image_turn_id
            && row["payload"]["model"].is_null()));
        let report = scan_codex_usage(&paths, Some(&log)).unwrap();
        assert_eq!(report.totals.input_tokens, 200);
        assert_eq!(report.totals.cached_input_tokens, 80);
        assert_eq!(report.totals.cache_write_input_tokens, 50);
        assert!(rows.iter().any(|row| row["type"] == "token_usage_record"
            && row["payload"]["requested_service_tier"] == "ultrafast"
            && row["payload"]["service_tier"] == "priority"));
    }

    #[test]
    fn deletes_a_session_after_it_is_closed() {
        let dir = tempdir().unwrap();
        let paths = CasPaths::from_codex_home(dir.path().join("codex"));
        let store = Store::new(&paths.chat_home().unwrap()).unwrap();
        let session = store
            .create(
                "To delete".into(),
                None,
                None,
                None,
                SpeedMode::Standard,
                ChatTools::default(),
            )
            .unwrap();
        let id = session.info.id;
        assert!(store.delete(id).is_err());
        drop(session);

        store.delete(id).unwrap();
        assert!(store.list().unwrap().is_empty());
        assert!(!store.root.join(id.to_string()).exists());
    }
}
