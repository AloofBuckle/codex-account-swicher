use crate::markdown;
use crate::session::{Session, summary_parts};
use crate::usage::Usage;
use cas_core::chat::ChatResponse;
use cas_ui::{dim, field, label, paint, select_menu_from, separator, tr, usage_color};
use crossterm::style::Color;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::Instant;

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn input(prompt: &str) -> io::Result<Option<String>> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim_end_matches(['\r', '\n']).to_owned()))
}

pub fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect()
}

pub fn select(title: &str, options: &[String], selected: usize) -> cas_core::Result<Option<usize>> {
    if options.is_empty() {
        println!("{title}  {}", dim(tr("暂无可选项", "No choices available")));
        return Ok(None);
    }
    if interactive() {
        return select_menu_from(title, options, selected, tr("返回", "Back"));
    }
    println!("{title}");
    for (i, row) in options.iter().enumerate() {
        println!("  {}. {row}", i + 1);
    }
    Ok(
        input(tr("输入编号，留空返回：", "Number (blank to go back): "))?
            .and_then(|line| line.trim().parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .filter(|&i| i < options.len()),
    )
}

pub struct StreamRenderer {
    output: String,
    reply: String,
    images: BTreeSet<PathBuf>,
    citations: BTreeSet<(String, String)>,
    started: Instant,
    first_text_ms: Option<u64>,
    attempt_had_delta: bool,
    summaries: BTreeMap<(String, u64), String>,
    section: Option<Section>,
    rich: bool,
    markdown_source: String,
    markdown_dirty: bool,
    markdown_width: usize,
    printed_heading: bool,
}

#[derive(serde::Serialize)]
pub struct PartialReply {
    pub text: String,
    pub summaries: Vec<String>,
    pub images: Vec<PathBuf>,
}

#[derive(PartialEq, Eq)]
enum Section {
    Answer,
    Summary(String, u64),
}

pub fn summary_heading() -> String {
    paint(tr("思考总结 › ", "summary> "), Color::Yellow)
}

impl StreamRenderer {
    pub fn new(started: Instant) -> Self {
        Self {
            output: String::new(),
            reply: String::new(),
            images: BTreeSet::new(),
            citations: BTreeSet::new(),
            started,
            first_text_ms: None,
            attempt_had_delta: false,
            summaries: BTreeMap::new(),
            section: None,
            rich: interactive(),
            markdown_source: String::new(),
            markdown_dirty: false,
            markdown_width: 0,
            printed_heading: false,
        }
    }

    pub fn event(&mut self, session: &Session, event: &Value, received_at: Instant) {
        match event["type"].as_str() {
            Some("response.output_text.delta" | "response.refusal.delta") => {
                if let Some(delta) = event["delta"].as_str() {
                    self.attempt_had_delta = true;
                    self.reply.push_str(&clean(delta));
                    self.first_text_ms.get_or_insert_with(|| {
                        received_at
                            .saturating_duration_since(self.started)
                            .as_millis()
                            .try_into()
                            .unwrap_or(u64::MAX)
                    });
                    self.write_text(Section::Answer, delta);
                }
            }
            Some(
                "response.reasoning_summary_text.delta"
                | "response.reasoning_summary_text.done"
                | "response.reasoning_summary_part.done",
            ) => {
                let delta = event["type"] == "response.reasoning_summary_text.delta";
                let text = if delta {
                    event["delta"].as_str()
                } else if event["type"] == "response.reasoning_summary_part.done" {
                    (event["part"]["type"] == "summary_text")
                        .then(|| event["part"]["text"].as_str())
                        .flatten()
                } else {
                    event["text"].as_str()
                };
                if let (Some(id), Some(index), Some(text)) = (
                    event["item_id"].as_str(),
                    event["summary_index"].as_u64(),
                    text,
                ) {
                    self.summary(id, index, text, delta);
                }
            }
            Some("response.web_search_call.searching") => {
                self.end_section();
                self.output.push_str(&format!(
                    "{}\n",
                    dim(tr("正在搜索网页…", "Searching the web…"))
                ));
            }
            Some("response.image_generation_call.generating") => {
                self.end_section();
                self.output.push_str(&format!(
                    "{}\n",
                    dim(tr("正在生成图片…", "Generating image…"))
                ));
            }
            Some("response.image_generation_call.partial_image") => {
                self.image(
                    session,
                    event["partial_image_b64"].as_str(),
                    tr("预览", "preview"),
                );
            }
            Some("response.output_item.done") => self.item(session, &event["item"]),
            Some("response.output_text.annotation.added") => self.citation(&event["annotation"]),
            _ => {}
        }
    }

    pub fn take_output(&mut self) -> String {
        std::mem::take(&mut self.output)
    }

    pub fn interrupt_attempt(&mut self) -> PartialReply {
        self.end_section();
        let partial = PartialReply {
            text: std::mem::take(&mut self.reply),
            summaries: std::mem::take(&mut self.summaries)
                .into_values()
                .map(|s| clean(&s))
                .collect(),
            images: std::mem::take(&mut self.images).into_iter().collect(),
        };
        self.citations.clear();
        self.attempt_had_delta = false;
        partial
    }

    pub fn partial_text(&self) -> &str {
        &self.reply
    }

    pub fn break_line(&mut self) {
        if self.rich {
            self.markdown_dirty = true;
        } else {
            self.section = None;
        }
    }

    pub fn refresh_markdown(&mut self) -> Option<String> {
        if !self.rich {
            return None;
        }
        let width = markdown::terminal_width();
        if !self.markdown_dirty && self.markdown_width == width {
            return None;
        }
        self.markdown_width = width;
        if self.markdown_dirty {
            let end = markdown::stable_prefix(&self.markdown_source);
            if end > 0 {
                let source: String = self.markdown_source.drain(..end).collect();
                let committed = self.render_block(&source, width);
                self.printed_heading = true;
                self.output.push_str(&committed);
                self.output.push_str("\n\n");
            }
        }
        self.markdown_dirty = false;
        if self.markdown_source.is_empty() {
            return Some(String::new());
        }
        Some(self.render_block(&self.markdown_source, width))
    }

    pub fn first_text_ms(&self) -> Option<u64> {
        self.first_text_ms
    }

    fn summary(&mut self, id: &str, index: u64, text: &str, delta: bool) {
        let key = (id.to_owned(), index);
        let previous = self.summaries.entry(key.clone()).or_default();
        let tail = if delta {
            text
        } else {
            text.strip_prefix(previous.as_str()).unwrap_or("")
        };
        if !tail.is_empty() {
            previous.push_str(tail);
            self.write_text(Section::Summary(key.0, key.1), tail);
        }
    }

    fn render_block(&self, source: &str, width: usize) -> String {
        if let Some(section) = &self.section
            && !self.printed_heading
        {
            return markdown::with_heading(&section_heading(section), source, width);
        }
        markdown::render(source, width).join("\n")
    }

    fn end_section(&mut self) {
        if self.rich && self.section.is_some() {
            let source = std::mem::take(&mut self.markdown_source);
            if !source.is_empty() {
                let rendered = self.render_block(&source, markdown::terminal_width());
                self.output.push_str(&rendered);
                self.output.push('\n');
            }
            self.markdown_dirty = true;
        } else if self.section.is_some() {
            self.output.push('\n');
        }
        self.section = None;
        self.printed_heading = false;
    }

    fn write_text(&mut self, section: Section, text: &str) {
        if self.section.as_ref() != Some(&section) {
            self.end_section();
            if !self.rich {
                self.output.push_str(&section_heading(&section));
            }
            self.section = Some(section);
        }
        if self.rich {
            self.markdown_source.push_str(&clean(text));
            self.markdown_dirty = true;
        } else {
            self.output.push_str(&clean(text));
        }
    }

    fn image(&mut self, session: &Session, data: Option<&str>, label: &str) {
        if let Some(data) = data {
            match session.save_base64(data) {
                Ok(path) => {
                    if self.images.insert(path.clone()) {
                        self.end_section();
                        self.output.push_str(&format!(
                            "\n{} {}\n",
                            cas_ui::label(format!("[{label}]")),
                            clean(&path.display().to_string())
                        ));
                    }
                }
                Err(error) => self.output.push_str(&format!(
                    "\n{} {}\n",
                    tr("保存图片失败：", "Unable to save image:"),
                    clean(&error.to_string())
                )),
            }
        }
    }

    fn item(&mut self, session: &Session, item: &Value) {
        if item["type"] == "image_generation_call" {
            self.image(session, item["result"].as_str(), tr("图片", "image"));
        }
        if item["type"] == "reasoning" {
            let id = item["id"].as_str().unwrap_or("");
            for (index, text) in summary_parts(item) {
                self.summary(id, index, text, false);
            }
        }
        for part in item["content"].as_array().into_iter().flatten() {
            for reference in part["annotations"].as_array().into_iter().flatten() {
                self.citation(reference);
            }
        }
    }

    fn citation(&mut self, reference: &Value) {
        let Some(url) = reference["url"].as_str() else {
            return;
        };
        let title = reference["title"].as_str().unwrap_or(url);
        if url.starts_with("https://") || url.starts_with("http://") {
            self.citations.insert((clean(title), clean(url)));
        }
    }

    pub fn finish(mut self, session: &Session, response: &ChatResponse) -> String {
        for item in &response.output {
            self.item(session, item);
            if !self.attempt_had_delta && item["role"] == "assistant" {
                for part in item["content"].as_array().into_iter().flatten() {
                    if let Some(text) = part["text"].as_str().or_else(|| part["refusal"].as_str()) {
                        self.write_text(Section::Answer, text);
                    }
                }
            }
        }
        self.end_section();
        for (title, url) in self.citations {
            self.output
                .push_str(&format!("  {}  {}\n", paint(title, Color::Blue), dim(url)));
        }
        if let Some(raw) = response.usage.as_ref() {
            let usage = Usage::from_response(Some(raw), response.tool_usage.as_ref());
            self.output
                .push_str(&usage_line(tr("本轮 Token", "Turn tokens"), Some(&usage)));
        }
        self.output
    }
}

fn section_heading(section: &Section) -> String {
    match section {
        Section::Answer => label(tr("助手 › ", "assistant> ")),
        Section::Summary(..) => summary_heading(),
    }
}

fn number(n: Option<u64>) -> String {
    n.map_or_else(|| tr("未知", "unknown").into(), |n| n.to_string())
}

pub fn print_usage(heading: &str, usage: Option<&Usage>) {
    print!("{}", usage_line(heading, usage));
}

fn usage_line(heading: &str, usage: Option<&Usage>) -> String {
    let Some(usage) = usage else {
        return format!(
            "{}  {}\n",
            label(heading),
            dim(tr("暂无上游用量", "No usage reported"))
        );
    };
    let hit = usage
        .input
        .zip(usage.cached)
        .filter(|&(input, _)| input > 0)
        .map(|(input, cached)| {
            let percent = 100.0 * cached as f64 / input as f64;
            format!(
                "{}{}{}",
                dim(tr("（", " (")),
                paint(
                    format!("{percent:.1}%"),
                    usage_color(percent.round() as i32)
                ),
                dim(tr("）", ")"))
            )
        })
        .unwrap_or_default();
    let mut fields = vec![
        field(tr("输入", "in"), &number(usage.input), Color::Cyan),
        format!(
            "{}{hit}",
            field(
                tr("缓存命中", "cached"),
                &number(usage.cached),
                Color::Green
            )
        ),
        field(
            tr("缓存写入", "written"),
            &number(usage.written),
            Color::DarkGrey,
        ),
        field(tr("输出", "out"), &number(usage.output), Color::Blue),
        field(
            tr("推理", "reasoning"),
            &number(usage.reasoning),
            Color::Yellow,
        ),
        field(tr("总计", "total"), &number(usage.total), Color::White),
    ];
    if let Some(n) = usage.searches.filter(|&n| n > 0) {
        fields.push(field(
            tr("搜索次数", "searches"),
            &n.to_string(),
            Color::Blue,
        ));
    }
    if let Some(n) = usage.image_tokens.filter(|&n| n > 0) {
        fields.push(field(
            tr("生图 Token", "image tool tokens"),
            &n.to_string(),
            Color::Magenta,
        ));
    }
    format!("{}  {}\n", label(heading), fields.join(&separator()))
}
