use cas_ui::{color_enabled, visible_width};
use crossterm::style::{Attribute, Color, ContentStyle, Stylize};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn parser(source: &str) -> Parser<'_> {
    Parser::new_ext(
        source,
        Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_MATH,
    )
}

pub fn terminal_width() -> usize {
    crossterm::terminal::size()
        .map(|(width, _)| usize::from(width.saturating_sub(1).max(2)))
        .unwrap_or(79)
}

pub fn render(source: &str, width: usize) -> Vec<String> {
    render_with_color(source, width, color_enabled())
}

fn render_with_color(source: &str, width: usize, color: bool) -> Vec<String> {
    let mut view = Renderer::new(width.max(2), color);
    for event in parser(source) {
        view.event(event);
    }
    view.flush();
    while view.lines.last().is_some_and(String::is_empty) {
        view.lines.pop();
    }
    view.lines
}

pub fn source_marks(source: &str) -> Vec<Range<usize>> {
    let mut marks: Vec<_> = parser(source)
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Start(
                Tag::Heading { .. }
                | Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::CodeBlock(_),
            )
            | Event::Code(_) => Some(range),
            Event::Start(Tag::Item | Tag::BlockQuote(_)) => {
                let prefix = source[range.clone()].trim_start_matches(' ');
                let start = range.start + source[range.clone()].len() - prefix.len();
                let length = prefix
                    .bytes()
                    .take_while(|byte| {
                        matches!(byte, b'>' | b'-' | b'+' | b'*' | b'.' | b')' | b'0'..=b'9')
                    })
                    .count();
                (length != 0).then_some(start..start + length)
            }
            _ => None,
        })
        .collect();
    marks.sort_unstable_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in marks {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

/// Commit preceding top-level blocks only after a following block starts and
/// a blank line separates them. Keep bracketed source together so reference
/// definitions can still change inline rendering farther back in the stream.
pub fn stable_prefix(source: &str) -> usize {
    if !source.contains("\n\n") {
        return 0;
    }
    let mut depth = 0;
    let mut last_end = None;
    let mut cut = 0;
    for (event, range) in parser(source).into_offset_iter() {
        match event {
            Event::Start(_) => {
                if depth == 0
                    && let Some(end) = last_end
                    && range.start > end
                    && source[..range.start].ends_with("\n\n")
                    && !source[cut..range.start].contains('[')
                {
                    cut = range.start;
                }
                depth += 1;
            }
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    last_end = Some(range.end);
                }
            }
            _ => {}
        }
    }
    cut
}

struct List {
    next: Option<u64>,
    marker: Option<String>,
    indent: usize,
}

struct Table {
    alignments: Vec<Alignment>,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
}

struct Renderer {
    width: usize,
    color: bool,
    lines: Vec<String>,
    line: String,
    column: usize,
    gap: bool,
    style: ContentStyle,
    styles: Vec<ContentStyle>,
    links: Vec<String>,
    lists: Vec<List>,
    quotes: usize,
    code: bool,
    table: Option<Table>,
}

impl Renderer {
    fn new(width: usize, color: bool) -> Self {
        Self {
            width,
            color,
            lines: Vec::new(),
            line: String::new(),
            column: 0,
            gap: false,
            style: ContentStyle::default(),
            styles: Vec::new(),
            links: Vec::new(),
            lists: Vec::new(),
            quotes: 0,
            code: false,
            table: None,
        }
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.text(&text, self.style)
            }
            Event::Code(text) => self.text(
                &text,
                ContentStyle {
                    foreground_color: Some(Color::Green),
                    ..self.style
                },
            ),
            Event::InlineMath(text) => self.text(&format!("${text}$"), self.style),
            Event::DisplayMath(text) => self.text(&format!("$${text}$$"), self.style),
            Event::SoftBreak => self.text(" ", self.style),
            Event::HardBreak => self.newline(),
            Event::Rule => {
                self.paragraph_gap();
                self.text(&"─".repeat(self.width.min(36)), self.style);
                self.paragraph_gap();
            }
            Event::TaskListMarker(checked) => {
                self.text(if checked { "[x] " } else { "[ ] " }, self.style)
            }
            Event::FootnoteReference(name) => self.text(&format!("[{name}]"), self.style),
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                if self.lists.is_empty() {
                    self.paragraph_gap();
                }
            }
            Tag::Heading { .. } => {
                self.paragraph_gap();
                self.push_style(|style| {
                    style.foreground_color = Some(Color::Cyan);
                    style.attributes.set(Attribute::Bold);
                });
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.quotes += 1;
            }
            Tag::List(first) => {
                self.flush();
                self.lists.push(List {
                    next: first,
                    marker: None,
                    indent: 0,
                });
            }
            Tag::Item => {
                self.flush();
                if let Some(list) = self.lists.last_mut() {
                    let marker = match &mut list.next {
                        Some(number) => {
                            let marker = format!("{number}. ");
                            *number = number.saturating_add(1);
                            marker
                        }
                        None => "• ".into(),
                    };
                    list.indent = marker.width();
                    list.marker = Some(marker);
                }
            }
            Tag::CodeBlock(kind) => {
                self.paragraph_gap();
                self.code = true;
                self.push_style(|style| style.foreground_color = Some(Color::Green));
                if let CodeBlockKind::Fenced(lang) = kind {
                    if let Some(language) = lang.split_whitespace().next() {
                        self.text(
                            language,
                            ContentStyle {
                                foreground_color: Some(Color::DarkGrey),
                                ..Default::default()
                            },
                        );
                        self.flush();
                    }
                }
            }
            Tag::Strong => self.push_style(|style| style.attributes.set(Attribute::Bold)),
            Tag::Emphasis => self.push_style(|style| style.attributes.set(Attribute::Italic)),
            Tag::Strikethrough => {
                self.push_style(|style| style.attributes.set(Attribute::CrossedOut))
            }
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push(dest_url.into_string());
                self.push_style(|style| style.foreground_color = Some(Color::Blue));
            }
            Tag::Table(alignments) => {
                self.paragraph_gap();
                self.table = Some(Table {
                    alignments,
                    rows: Vec::new(),
                    row: Vec::new(),
                    cell: String::new(),
                });
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => {
                if matches!(tag, TagEnd::Heading(_)) {
                    self.pop_style();
                }
                if self.lists.is_empty() {
                    self.paragraph_gap();
                } else {
                    self.flush();
                }
            }
            TagEnd::BlockQuote(_) => {
                self.paragraph_gap();
                self.quotes = self.quotes.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                self.paragraph_gap();
                self.code = false;
                self.pop_style();
            }
            TagEnd::Item => self.flush(),
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.paragraph_gap();
                }
            }
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => self.pop_style(),
            TagEnd::Link | TagEnd::Image => {
                self.pop_style();
                if let Some(destination) = self.links.pop().filter(|s| !s.is_empty()) {
                    // Write a destination as inert terminal text, including for Markdown images.
                    self.text(
                        &format!(" ({destination})"),
                        ContentStyle {
                            foreground_color: Some(Color::DarkGrey),
                            ..self.style
                        },
                    );
                }
            }
            TagEnd::TableCell => {
                if let Some(table) = &mut self.table {
                    table.row.push(std::mem::take(&mut table.cell));
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    table.rows.push(std::mem::take(&mut table.row));
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.render_table(table);
                }
                self.paragraph_gap();
            }
            _ => {}
        }
    }

    fn push_style(&mut self, update: impl FnOnce(&mut ContentStyle)) {
        self.styles.push(self.style);
        update(&mut self.style);
    }

    fn pop_style(&mut self) {
        self.style = self.styles.pop().unwrap_or_default();
    }

    fn start_line(&mut self) {
        if self.column != 0 || !self.line.is_empty() {
            return;
        }
        if std::mem::take(&mut self.gap)
            && !self.lines.is_empty()
            && self.lines.last().is_some_and(|line| !line.is_empty())
        {
            self.lines.push(String::new());
        }
        let mut prefix = "│ ".repeat(self.quotes);
        for list in &mut self.lists {
            if let Some(marker) = list.marker.take() {
                prefix.push_str(&marker);
            } else {
                prefix.push_str(&" ".repeat(list.indent));
            }
        }
        if self.code {
            prefix.push_str("│ ");
        }
        let prefix = clip(&prefix, self.width.saturating_sub(2));
        self.column = prefix.width();
        if self.color {
            self.line.push_str(&prefix.dark_grey().to_string());
        } else {
            self.line.push_str(prefix);
        }
    }

    fn text(&mut self, source: &str, style: ContentStyle) {
        let text = crate::tui::clean(source);
        if let Some(table) = &mut self.table {
            table.cell.push_str(&text.replace(['\n', '\t'], " "));
            return;
        }
        self.start_line();
        let mut chunk = String::new();
        for ch in text.chars() {
            if ch == '\n' {
                self.push_chunk(&mut chunk, style);
                self.newline();
                continue;
            }
            self.start_line();
            let ch_width = if ch == '\t' {
                4 - (self.column % 4)
            } else {
                ch.width().unwrap_or(0)
            };
            if self.column + ch_width > self.width {
                self.push_chunk(&mut chunk, style);
                self.newline();
                self.start_line();
            }
            if ch == '\t' {
                let spaces = (4 - (self.column % 4)).min(self.width - self.column);
                chunk.push_str(&" ".repeat(spaces));
                self.column += spaces;
            } else {
                chunk.push(ch);
                self.column += ch_width;
            }
        }
        self.push_chunk(&mut chunk, style);
    }

    fn push_chunk(&mut self, chunk: &mut String, style: ContentStyle) {
        if !chunk.is_empty() {
            if self.color {
                self.line.push_str(&style.apply(chunk.as_str()).to_string());
            } else {
                self.line.push_str(chunk);
            }
            chunk.clear();
        }
    }

    fn newline(&mut self) {
        self.lines.push(std::mem::take(&mut self.line));
        self.column = 0;
    }

    fn flush(&mut self) {
        if !self.line.is_empty() {
            self.newline();
        }
    }

    fn paragraph_gap(&mut self) {
        self.flush();
        self.gap = true;
    }

    fn render_table(&mut self, table: Table) {
        let Some(header) = table.rows.first() else {
            return;
        };
        let count = header.len();
        if count == 0 {
            return;
        }
        let widths: Vec<_> = (0..count)
            .map(|index| {
                table
                    .rows
                    .iter()
                    .filter_map(|row| row.get(index))
                    .map(|text| text.width())
                    .max()
                    .unwrap_or(0)
                    .max(1)
            })
            .collect();
        let mut heading = ContentStyle {
            foreground_color: Some(Color::Cyan),
            ..Default::default()
        };
        heading.attributes.set(Attribute::Bold);
        let indent = 2 * self.quotes + self.lists.iter().map(|item| item.indent).sum::<usize>();
        if widths.iter().sum::<usize>() + (count - 1) * 3 + indent <= self.width {
            for (row_index, row) in table.rows.iter().enumerate() {
                let line = widths
                    .iter()
                    .enumerate()
                    .map(|(i, &width)| {
                        let text = row.get(i).map(String::as_str).unwrap_or("");
                        let space = width.saturating_sub(text.width());
                        let before = match table.alignments.get(i) {
                            Some(Alignment::Right) => space,
                            Some(Alignment::Center) => space / 2,
                            _ => 0,
                        };
                        format!("{}{text}{}", " ".repeat(before), " ".repeat(space - before))
                    })
                    .collect::<Vec<_>>()
                    .join(" │ ");
                self.text(
                    line.trim_end(),
                    if row_index == 0 { heading } else { self.style },
                );
                self.flush();
                if row_index == 0 {
                    self.text(
                        &widths
                            .iter()
                            .map(|&n| "─".repeat(n))
                            .collect::<Vec<_>>()
                            .join("─┼─"),
                        self.style,
                    );
                    self.flush();
                }
            }
        } else if table.rows.len() == 1 {
            self.text(&header.join(" │ "), heading);
            self.flush();
        } else {
            for row in &table.rows[1..] {
                for (i, name) in header.iter().enumerate() {
                    self.text(&format!("{name}: "), heading);
                    if let Some(cell) = row.get(i) {
                        self.text(cell, self.style);
                    }
                    self.flush();
                }
                self.paragraph_gap();
            }
        }
    }
}

fn clip(text: &str, cells: usize) -> &str {
    let mut width = 0;
    for (i, ch) in text.char_indices() {
        width += ch.width().unwrap_or(0);
        if width > cells {
            return &text[..i];
        }
    }
    text
}

pub fn with_heading(heading: &str, source: &str, width: usize) -> String {
    let lines = render(source, width);
    if lines.len() == 1 && visible_width(heading) + visible_width(&lines[0]) <= width {
        return format!("{heading}{}", lines[0]);
    }
    if lines.is_empty() {
        return heading.trim_end().to_owned();
    }
    format!("{}\n{}", heading.trim_end(), lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_headings_code_links_and_tables_in_a_terminal() {
        let document = "# Title\n\n**bold** and \x1b[31mred\n\n- one\n- two\n\n```rs\n  fn f() {}\n```\n\n| key | value |\n|---|---|\n| name | 姓名 |\n\n[ref][name]\n\n[name]: https://example.test/";
        let lines = render_with_color(document, 40, false).join("\n");
        assert!(lines.contains("Title\n\nbold and [31mred"), "{lines}");
        assert!(lines.contains("• one\n• two"), "{lines}");
        assert!(lines.contains("│   fn f() {}"), "{lines}");
        assert!(
            lines.contains("key") && lines.contains("│") && lines.contains("姓名"),
            "{lines}"
        );
        assert!(lines.contains("ref (https://example.test/)"), "{lines}");
        assert!(!lines.contains('\x1b'));
    }

    #[test]
    fn uses_labelled_rows_when_the_table_does_not_fit() {
        let source = "| header one | header two |\n|---|---|\n| value | another |\n";
        let lines = render_with_color(source, 17, false).join("\n");
        assert!(lines.contains("header one: value"), "{lines}");
        assert!(!lines.contains('|'));
        assert!(lines.lines().all(|line| line.width() <= 17));
    }

    #[test]
    fn leaves_reference_dependent_source_uncommitted() {
        assert_eq!(stable_prefix("plain\n\nnext"), 7);
        assert_eq!(stable_prefix("read [this][x]\n\nnext"), 0);
        assert_eq!(stable_prefix("```js\nassert(true)\n"), 0);
        assert_eq!(stable_prefix("| a | b |\n|---|---|\n|1|2|\n"), 0);
    }
}
