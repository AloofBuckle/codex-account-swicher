use crate::{markdown, session::image_type, tui};
use base64::{Engine, engine::general_purpose::STANDARD};
use cas_ui::{RawModeGuard, color_enabled, dim, tr, visible_width};
use crossterm::{
    cursor,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute, queue,
    style::{Print, Stylize},
    terminal::{self, Clear, ClearType},
};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::ops::Range;
use std::process::{Command, Stdio};
use std::time::Duration;
use unicode_width::UnicodeWidthChar;

const TAG_PREFIX: &str = "[Image #";

pub struct Attachment {
    bytes: Vec<u8>,
    mime: &'static str,
}

impl Attachment {
    pub fn new(bytes: Vec<u8>) -> io::Result<Self> {
        let (mime, _) = image_type(&bytes).ok_or_else(|| {
            io::Error::other(tr(
                "图片必须为 PNG、JPEG、WebP 或 GIF",
                "Use a PNG, JPEG, WebP, or GIF image.",
            ))
        })?;
        Ok(Self { bytes, mime })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

pub fn image_tag(number: usize) -> String {
    format!("{TAG_PREFIX}{number}]")
}

#[derive(Default)]
pub struct Attachments(Vec<Option<Attachment>>);

impl Attachments {
    pub fn add(&mut self, image: Attachment) -> String {
        self.0.push(Some(image));
        image_tag(self.0.len())
    }

    pub fn get(&self, index: usize) -> Option<&Attachment> {
        self.0.get(index)?.as_ref()
    }

    pub fn take(&mut self, index: usize) -> Option<Attachment> {
        self.0.get_mut(index)?.take()
    }

    pub fn tags(&self) -> String {
        self.0
            .iter()
            .enumerate()
            .filter(|(_, image)| image.is_some())
            .map(|(index, _)| image_tag(index + 1))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

fn image_tags(text: &str) -> impl Iterator<Item = (Range<usize>, Option<usize>)> + '_ {
    text.match_indices(TAG_PREFIX).filter_map(|(start, _)| {
        let tail = &text[start + TAG_PREFIX.len()..];
        let (number, _) = tail.split_once(']')?;
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let end = start + TAG_PREFIX.len() + number.len() + 1;
        let index = number.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        Some((start..end, index))
    })
}

pub fn has_image_tags(source: &str) -> bool {
    image_tags(source).next().is_some()
}

fn linked_tags<'a>(
    text: &'a str,
    images: &'a Attachments,
) -> impl Iterator<Item = (Range<usize>, usize)> + 'a {
    image_tags(text).filter_map(|(range, id)| {
        let index = id?;
        images.get(index)?;
        Some((range, index))
    })
}

pub fn message(prompt: &str, images: &Attachments) -> io::Result<(Value, Vec<usize>)> {
    let mut content = Vec::new();
    let mut used = Vec::new();
    let mut sent = 0;
    for (range, index) in image_tags(prompt) {
        let (index, image) = index
            .and_then(|i| images.get(i).map(|image| (i, image)))
            .ok_or_else(|| {
                io::Error::other(format!(
                    "{} {}",
                    tr("找不到对应的图片", "No attachment for"),
                    &prompt[range.clone()]
                ))
            })?;
        if sent < range.start {
            content.push(json!({"type":"input_text","text":&prompt[sent..range.start]}));
        }
        content.push(json!({"type":"input_image","image_url":format!("data:{};base64,{}", image.mime, STANDARD.encode(&image.bytes))}));
        if !used.contains(&index) {
            used.push(index);
        }
        sent = range.end;
    }
    if sent < prompt.len() || content.is_empty() {
        content.push(json!({"type":"input_text","text":&prompt[sent..]}));
    }
    Ok((
        json!({"type":"message","role":"user","content":content}),
        used,
    ))
}

#[derive(Default)]
pub struct Draft {
    text: String,
    cursor: usize,
    preferred_column: Option<usize>,
}

impl Draft {
    pub fn new(text: String) -> Self {
        Self {
            cursor: text.len(),
            text,
            preferred_column: None,
        }
    }
}

pub enum Input {
    Submitted(String),
    QueueReady,
    Closed,
}

pub struct Refresh {
    pub output: String,
    pub preview: Option<String>,
    pub working: bool,
    pub queue_ready: bool,
}

pub fn input(
    prompt: &str,
    editing: &mut Draft,
    images: &mut Attachments,
    mut tick: impl FnMut() -> Refresh,
) -> io::Result<Input> {
    let mut draft = std::mem::take(&mut editing.text);
    let mut at = editing.cursor.min(draft.len());
    let mut preferred_column = editing.preferred_column;
    if !tui::interactive() {
        return Ok(match tui::input(prompt)? {
            Some(text)
                if !text.starts_with('/') && !text.contains(TAG_PREFIX) && !draft.is_empty() =>
            {
                Input::Submitted(format!("{text} {draft}"))
            }
            Some(text) => Input::Submitted(text),
            None => Input::Closed,
        });
    }
    let _raw = RawModeGuard::enable()?;
    let mut out = io::stdout();
    execute!(out, EnableBracketedPaste)?;
    let _paste = PasteMode;
    let mut frame = Frame::default();
    let mut hint = None;
    let mut tail = String::new();
    let mut preview = String::new();
    let mut working = false;
    let mut repaint = true;
    loop {
        if let Some((range, _)) =
            linked_tags(&draft, images).find(|(r, _)| r.start < at && at < r.end)
        {
            at = range.end;
        }
        let refresh = tick();
        if working != refresh.working {
            working = refresh.working;
            repaint = true;
        }
        if let Some(updated) = refresh.preview {
            preview = updated;
            repaint = true;
        } else if !working && !preview.is_empty() {
            preview.clear();
            repaint = true;
        }
        if !refresh.output.is_empty() {
            frame.clear(&mut out)?;
            tail.push_str(&refresh.output.replace('\t', "    "));
            publish_lines(&mut out, &mut tail)?;
            repaint = true;
        }
        if refresh.queue_ready {
            frame.clear(&mut out)?;
            if !tail.is_empty() {
                execute!(out, Print(&tail), Print("\r\n"))?;
            }
            *editing = Draft {
                text: draft,
                cursor: at,
                preferred_column,
            };
            return Ok(Input::QueueReady);
        }
        if repaint {
            let status = hint.or_else(|| working.then_some(tr("模型处理中…", "Model working…")));
            let live = if preview.is_empty() { &tail } else { &preview };
            frame.draw(&mut out, prompt, &draft, at, status, images, live)?;
            repaint = false;
        }
        if working && !event::poll(Duration::from_millis(35))? {
            continue;
        }
        repaint = true;
        hint = None;
        match event::read()? {
            Event::Paste(value) => {
                preferred_column = None;
                insert(&mut draft, &mut at, &paste_text(&value));
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let control = key.modifiers.contains(KeyModifiers::CONTROL);
                if !matches!(key.code, KeyCode::Up | KeyCode::Down) {
                    preferred_column = None;
                }
                match key.code {
                    KeyCode::Char('c') if control => {
                        frame.close(&mut out)?;
                        return Ok(Input::Closed);
                    }
                    KeyCode::Char('d') if control && draft.is_empty() => {
                        frame.close(&mut out)?;
                        return Ok(Input::Closed);
                    }
                    KeyCode::Char('d') if control => {
                        let end = next(&draft, at, images);
                        delete(&mut draft, at..end, images);
                    }
                    KeyCode::Char('v') if control => {
                        if let Some(value) = clipboard() {
                            match value {
                                Clipboard::Image(image) => {
                                    insert(&mut draft, &mut at, &images.add(image))
                                }
                                Clipboard::Text(text) => {
                                    insert(&mut draft, &mut at, &paste_text(&text))
                                }
                            }
                        } else {
                            hint = Some(tr(
                                "剪贴板不可读取。也可以用 /image 路径添加图片。",
                                "Clipboard unavailable. Use /image PATH to add an image.",
                            ));
                        }
                    }
                    KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        insert(&mut draft, &mut at, "\n")
                    }
                    KeyCode::Enter => {
                        frame.clear(&mut out)?;
                        if !tail.is_empty() {
                            queue!(out, Print(&tail), Print("\r\n"))?;
                        }
                        let echo = submitted_message(prompt, &draft);
                        execute!(out, Print(echo.replace('\n', "\r\n")), Print("\r\n"))?;
                        *editing = Draft::default();
                        return Ok(Input::Submitted(draft));
                    }
                    KeyCode::Esc if !draft.is_empty() => {
                        draft.clear();
                        at = 0;
                        images.clear();
                    }
                    KeyCode::Left => at = previous(&draft, at, images),
                    KeyCode::Right => at = next(&draft, at, images),
                    KeyCode::Up | KeyCode::Down => {
                        at = move_vertical(
                            &frame.stops,
                            at,
                            &mut preferred_column,
                            key.code == KeyCode::Up,
                        );
                    }
                    KeyCode::Home => at = 0,
                    KeyCode::End => at = draft.len(),
                    KeyCode::Char('a') if control => at = 0,
                    KeyCode::Char('e') if control => at = draft.len(),
                    KeyCode::Char('u') if control => {
                        delete(&mut draft, 0..at, images);
                        at = 0;
                    }
                    KeyCode::Backspace => {
                        let left = previous(&draft, at, images);
                        delete(&mut draft, left..at, images);
                        at = left;
                    }
                    KeyCode::Delete => {
                        let end = next(&draft, at, images);
                        delete(&mut draft, at..end, images);
                    }
                    KeyCode::Char(ch) if !control && !ch.is_control() => {
                        draft.insert(at, ch);
                        at += ch.len_utf8();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn paste_text(value: &str) -> String {
    tui::clean(&value.replace("\r\n", "\n").replace('\r', "\n"))
}

fn submitted_message(prompt: &str, draft: &str) -> String {
    if draft.starts_with('/') || has_image_tags(draft) || draft.trim().is_empty() {
        return format!("{prompt}{}", tui::clean(draft).replace('\t', "    "));
    }
    markdown::with_heading(prompt, draft, markdown::terminal_width())
}

fn insert(draft: &mut String, at: &mut usize, text: &str) {
    draft.insert_str(*at, text);
    *at += text.len();
}

fn previous(text: &str, at: usize, images: &Attachments) -> usize {
    linked_tags(text, images)
        .find(|(range, _)| range.start < at && at <= range.end)
        .map_or_else(
            || text[..at].char_indices().next_back().map_or(0, |(i, _)| i),
            |(range, _)| range.start,
        )
}

fn next(text: &str, at: usize, images: &Attachments) -> usize {
    linked_tags(text, images)
        .find(|(range, _)| range.contains(&at))
        .map_or_else(
            || at + text[at..].chars().next().map_or(0, char::len_utf8),
            |(range, _)| range.end,
        )
}

fn delete(text: &mut String, range: Range<usize>, images: &mut Attachments) {
    let removed: Vec<_> = linked_tags(&text[range.clone()], images)
        .map(|(_, index)| index)
        .collect();
    text.drain(range);
    for index in removed {
        if !linked_tags(text, images).any(|(_, id)| id == index) {
            images.0[index] = None;
        }
    }
}

struct PasteMode;
impl Drop for PasteMode {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
    }
}

#[derive(Default)]
struct Frame {
    cursor_row: u16,
    end_row: u16,
    footer: bool,
    stops: Vec<CursorStop>,
}

impl Frame {
    fn draw(
        &mut self,
        out: &mut impl Write,
        prompt: &str,
        draft: &str,
        at: usize,
        hint: Option<&str>,
        images: &Attachments,
        tail: &str,
    ) -> io::Result<()> {
        let (width, height) = terminal::size()?;
        let columns = usize::from(width.saturating_sub(1).max(1));
        let (lines, stops) = layout(prompt, draft, columns, images);
        let CursorStop { row, column, .. } =
            cursor_stop(&stops, at).expect("layout has a cursor stop");
        let available = usize::from(height.saturating_sub(2 + u16::from(hint.is_some())).max(1));
        let reserved_draft = lines.len().min((available / 2).max(1));
        let mut preview: Vec<_> = tail
            .lines()
            .rev()
            .take(available.saturating_sub(reserved_draft))
            .collect();
        preview.reverse();
        let tail_rows = preview.len() as u16;
        let room = (available - preview.len()).max(1);
        let start = (row / room) * room;
        let end = lines.len().min(start + room);
        self.clear(out)?;
        for line in preview {
            queue!(out, Print(line), Print("\r\n"))?;
        }
        if start > 0 {
            queue!(out, Print(dim("…")), Print("\r\n"))?;
        }
        for (i, line) in lines[start..end].iter().enumerate() {
            if i > 0 {
                queue!(out, Print("\r\n"))?;
            }
            queue!(out, Print(line))?;
        }
        if let Some(hint) = hint {
            queue!(out, Print("\r\n"), Print(dim(fit(hint, columns))))?;
        }
        let offset = u16::from(start > 0) + tail_rows;
        self.cursor_row = (row - start) as u16 + offset;
        self.end_row = (end - start - 1) as u16 + offset + u16::from(hint.is_some());
        self.footer = hint.is_some();
        self.stops = stops;
        if self.end_row > self.cursor_row {
            queue!(out, cursor::MoveUp(self.end_row - self.cursor_row))?;
        }
        queue!(out, cursor::MoveToColumn(column.min(columns) as u16))?;
        out.flush()
    }

    fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.cursor_row > 0 {
            queue!(out, cursor::MoveUp(self.cursor_row))?;
        }
        queue!(
            out,
            cursor::MoveToColumn(0),
            Clear(ClearType::FromCursorDown)
        )?;
        *self = Self::default();
        Ok(())
    }

    fn close(&self, out: &mut impl Write) -> io::Result<()> {
        if self.end_row > self.cursor_row {
            queue!(out, cursor::MoveDown(self.end_row - self.cursor_row))?;
        }
        if self.footer {
            execute!(out, cursor::MoveToColumn(0), Clear(ClearType::CurrentLine))
        } else {
            execute!(out, Print("\r\n"))
        }
    }
}

fn publish_lines(out: &mut impl Write, text: &mut String) -> io::Result<()> {
    if let Some(end) = text.rfind('\n') {
        let complete: String = text.drain(..=end).collect();
        queue!(out, Print(complete.replace('\n', "\r\n")))?;
    }
    let columns = usize::from(terminal::size()?.0.saturating_sub(1).max(2));
    while let Some(end) = wrap_at(text, columns) {
        let complete: String = text.drain(..end).collect();
        queue!(out, Print(complete), Print("\r\n"))?;
    }
    out.flush()
}

fn wrap_at(line: &str, columns: usize) -> Option<usize> {
    let mut chars = line.char_indices().peekable();
    let mut width = 0;
    while let Some((offset, ch)) = chars.next() {
        if ch == '\x1b' && chars.peek().is_some_and(|(_, next)| *next == '[') {
            chars.next();
            for (_, part) in chars.by_ref() {
                if ('@'..='~').contains(&part) {
                    break;
                }
            }
            continue;
        }
        width += ch.width().unwrap_or(0);
        if width > columns {
            return Some(offset);
        }
    }
    None
}

#[derive(Clone, Copy, Debug)]
struct CursorStop {
    offset: usize,
    row: usize,
    column: usize,
}

fn cursor_stop(stops: &[CursorStop], at: usize) -> Option<CursorStop> {
    let index = match stops.binary_search_by_key(&at, |stop| stop.offset) {
        Ok(index) | Err(index) => index,
    };
    stops.get(index).or_else(|| stops.last()).copied()
}

fn move_vertical(
    stops: &[CursorStop],
    at: usize,
    preferred: &mut Option<usize>,
    up: bool,
) -> usize {
    let Some(current) = cursor_stop(stops, at) else {
        return at;
    };
    let column = *preferred.get_or_insert(current.column);
    // A narrow terminal can wrap an image label onto rows with no legal insertion point.
    let row = if up {
        stops.iter().rev().find(|stop| stop.row < current.row)
    } else {
        stops.iter().find(|stop| stop.row > current.row)
    };
    row.and_then(|row| {
        stops
            .iter()
            .filter(|stop| stop.row == row.row)
            .min_by_key(|stop| stop.column.abs_diff(column))
    })
    .map_or(at, |stop| stop.offset)
}

fn layout(
    prompt: &str,
    draft: &str,
    columns: usize,
    images: &Attachments,
) -> (Vec<String>, Vec<CursorStop>) {
    let mut lines = vec![prompt.into()];
    let mut column = visible_width(prompt).min(columns);
    let mut stops = Vec::new();
    let mut tags = linked_tags(draft, images).peekable();
    let mut offset = 0;
    let highlight = color_enabled();
    let marks = if highlight {
        markdown::source_marks(draft)
    } else {
        Vec::new()
    };
    let mut marks = marks.into_iter().peekable();
    let mut marked = false;
    while offset < draft.len() {
        if tags.peek().is_some_and(|(range, _)| range.start == offset) {
            let (range, _) = tags.next().expect("tag was just inspected");
            let tag = &draft[range.clone()];
            set_mark(&mut lines, &mut marked, false);
            if column > 0 && column + tag.len() > columns {
                lines.push(String::new());
                column = 0;
            }
            stops.push(CursorStop {
                offset,
                row: lines.len() - 1,
                column,
            });
            // Tags are ASCII. Normally they fit on one row, even when preceded by wide text.
            for start in (0..tag.len()).step_by(columns) {
                if start > 0 {
                    lines.push(String::new());
                    column = 0;
                }
                let part = &tag[start..(start + columns).min(tag.len())];
                let line = lines.last_mut().expect("at least one row");
                if highlight {
                    line.push_str(&part.black().on_cyan().to_string());
                } else {
                    line.push_str(part);
                }
                column += part.len();
            }
            offset = range.end;
            continue;
        }
        let ch = draft[offset..].chars().next().expect("remaining text");
        let width = if ch == '\t' {
            4 - (column % 4)
        } else {
            ch.width().unwrap_or(0)
        };
        if ch != '\n' && column + width > columns {
            set_mark(&mut lines, &mut marked, false);
            lines.push(String::new());
            column = 0;
        }
        stops.push(CursorStop {
            offset,
            row: lines.len() - 1,
            column,
        });
        if ch == '\n' {
            set_mark(&mut lines, &mut marked, false);
            lines.push(String::new());
            column = 0;
        } else {
            while marks.peek().is_some_and(|range| range.end <= offset) {
                marks.next();
            }
            let colored = marks.peek().is_some_and(|range| range.contains(&offset));
            set_mark(&mut lines, &mut marked, colored);
            let line = lines.last_mut().expect("at least one row");
            if ch == '\t' {
                let spaces = (4 - (column % 4)).min(columns - column);
                line.push_str(&" ".repeat(spaces));
                column += spaces;
            } else {
                line.push(ch);
                column += width;
            }
        }
        offset += ch.len_utf8();
    }
    set_mark(&mut lines, &mut marked, false);
    stops.push(CursorStop {
        offset,
        row: lines.len() - 1,
        column,
    });
    (lines, stops)
}

fn set_mark(lines: &mut [String], marked: &mut bool, active: bool) {
    if *marked != active {
        let line = lines.last_mut().expect("at least one row");
        line.push_str(if active { "\x1b[36m" } else { "\x1b[39m" });
        *marked = active;
    }
}

fn fit(text: &str, columns: usize) -> String {
    let mut cells = 0;
    text.chars()
        .take_while(|c| {
            cells += c.width().unwrap_or(0);
            cells <= columns
        })
        .collect()
}

enum Clipboard {
    Image(Attachment),
    Text(String),
}

fn clipboard() -> Option<Clipboard> {
    let mime = ["image/png", "image/jpeg", "image/webp", "image/gif"];
    for (name, query) in [
        ("wl-paste", &["--list-types"][..]),
        (
            "xclip",
            &["-selection", "clipboard", "-o", "-t", "TARGETS"][..],
        ),
    ] {
        let Some(types) = capture(name, query).and_then(|out| String::from_utf8(out).ok()) else {
            continue;
        };
        for target in
            mime.into_iter()
                .chain(["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"])
        {
            if !types.lines().any(|line| line.trim() == target) {
                continue;
            }
            let args = if name == "wl-paste" {
                vec!["--no-newline", "--type", target]
            } else {
                vec!["-selection", "clipboard", "-o", "-t", target]
            };
            let Some(bytes) = capture(name, &args) else {
                continue;
            };
            if target.starts_with("image/") {
                if let Ok(image) = Attachment::new(bytes) {
                    return Some(Clipboard::Image(image));
                }
            } else if let Ok(text) = String::from_utf8(bytes) {
                return Some(Clipboard::Text(
                    text.replace("\r\n", "\n").replace('\r', "\n"),
                ));
            }
        }
    }
    None
}

fn capture(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tags_keep_image_and_text_in_prompt_order() {
        let png = Attachment::new(b"\x89PNG\r\n\x1a\nfirst".to_vec()).unwrap();
        let jpg = Attachment::new(b"\xff\xd8\xffsecond".to_vec()).unwrap();
        let mut images = Attachments::default();
        images.add(png);
        images.add(jpg);
        let (value, used) = message("above\n[Image #2]\nbetween[Image #1] below", &images).unwrap();
        let parts = value["content"].as_array().unwrap();
        assert_eq!(parts[0]["text"], "above\n");
        assert!(
            parts[1]["image_url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;")
        );
        assert_eq!(parts[2]["text"], "\nbetween");
        assert!(
            parts[3]["image_url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;")
        );
        assert_eq!(parts[4]["text"], " below");
        assert_eq!(used, [1, 0]);
        assert!(message("[Image #3]", &images).is_err());
        assert!(message("removed tag", &images).unwrap().1.is_empty());
    }

    #[test]
    fn moves_and_deletes_a_whole_tag_without_renumbering_survivors() {
        let mut images = Attachments::default();
        let file = || Attachment::new(b"\x89PNG\r\n\x1a\nfixture".to_vec()).unwrap();
        let first = images.add(file());
        let second = images.add(file());
        let mut text = format!("甲{first}乙{second}");
        let start = "甲".len();
        let end = start + first.len();
        assert_eq!(next(&text, start, &images), end);
        assert_eq!(previous(&text, end, &images), start);
        delete(&mut text, start..end, &mut images);
        assert_eq!(text, format!("甲乙{second}"));
        assert!(images.get(0).is_none());
        assert!(images.get(1).is_some());
        assert_eq!(message(&text, &images).unwrap().1, [1]);
        assert_eq!(images.add(file()), "[Image #3]");
    }

    #[test]
    fn vertical_movement_keeps_the_column_across_a_short_wide_character_row() {
        let images = Attachments::default();
        let text = "abcdef\n短\n123456";
        let (_, stops) = layout("", text, 20, &images);
        let mut preferred = None;
        let short = move_vertical(&stops, text.len(), &mut preferred, true);
        assert_eq!(short, "abcdef\n短".len());
        let first = move_vertical(&stops, short, &mut preferred, true);
        assert_eq!(first, "abcdef".len());
        assert_eq!(
            move_vertical(&stops, short, &mut preferred, false),
            text.len()
        );
    }

    #[test]
    fn vertical_movement_uses_wrapped_rows_and_never_enters_an_image_label() {
        let mut images = Attachments::default();
        let (_, stops) = layout("", "1234567", 4, &images);
        assert_eq!(move_vertical(&stops, 6, &mut None, true), 2);
        assert_eq!(move_vertical(&stops, 2, &mut None, false), 6);

        let tag = images.add(Attachment::new(b"\x89PNG\r\n\x1a\nfixture".to_vec()).unwrap());
        let text = format!("{tag}\nafter");
        let (_, stops) = layout("", &text, 4, &images);
        assert_eq!(move_vertical(&stops, 0, &mut None, false), tag.len());
        assert_eq!(move_vertical(&stops, tag.len(), &mut None, true), 0);
        assert!(
            stops
                .iter()
                .all(|stop| stop.offset == 0 || stop.offset >= tag.len())
        );
    }
}
