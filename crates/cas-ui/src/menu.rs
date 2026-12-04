use crate::{color_enabled, dim, tr, zh};
use cas_core::CasError;
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    queue,
    style::{Attribute, Print, SetAttribute},
    terminal::{self, Clear, ClearType},
};
use std::io::{self, IsTerminal, Write};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub struct RawModeGuard;

impl RawModeGuard {
    pub fn enable() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

/// The same wrap-around navigation is used by every keyboard selector,
/// including the manually edited usage date fields.
pub fn cycle_selection(selected: usize, count: usize, up: bool) -> usize {
    if count == 0 {
        return 0;
    }
    if up {
        if selected == 0 {
            count - 1
        } else {
            selected - 1
        }
    } else if selected == count - 1 {
        0
    } else {
        selected + 1
    }
}

pub fn select_menu(
    prompt: &str,
    labels: &[String],
    with_exit: bool,
) -> cas_core::Result<Option<usize>> {
    let cancel = with_exit.then_some(tr("不做更改", "No changes"));
    show_menu(prompt, labels, None, cancel, false)
}

pub fn select_menu_from(
    prompt: &str,
    labels: &[String],
    initial: usize,
    cancel: &str,
) -> cas_core::Result<Option<usize>> {
    show_menu(prompt, labels, Some(initial), Some(cancel), true)
}

fn show_menu(
    prompt: &str,
    labels: &[String],
    initial: Option<usize>,
    cancel: Option<&str>,
    show_keys: bool,
) -> cas_core::Result<Option<usize>> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(CasError::Verification(
            tr("交互菜单需要终端", "interactive menu requires a terminal").into(),
        ));
    }
    if labels.is_empty() {
        return Ok(None);
    }
    let _raw = RawModeGuard::enable()?;
    let mut stdout = io::stdout().lock();
    let offset = usize::from(cancel.is_some());
    let entries: Vec<_> = cancel
        .into_iter()
        .chain(labels.iter().map(String::as_str))
        .collect();
    let mut selected = initial.map_or(0, |i| i.min(labels.len() - 1) + offset);
    let mut displayed_rows = 0u16;
    let highlight = color_enabled();
    loop {
        if displayed_rows > 0 {
            clear_selector(&mut stdout, displayed_rows)?;
        }
        let (columns, rows) = terminal::size()?;
        let columns = usize::from(columns.max(1));
        let header_rows = wrapped_rows(prompt, columns);
        let height = usize::from(rows.saturating_sub(1));
        let total = entries
            .iter()
            .map(|label| menu_entry_rows(label, columns))
            .sum::<usize>();
        let footer = show_keys || total + header_rows > height;
        let keys = tr(
            "↑/↓ 选择 · Enter 确认 · Esc 返回",
            "↑/↓ select · Enter confirm · Esc back",
        );
        let footer_rows = if footer {
            wrapped_rows(keys, columns)
        } else {
            0
        };
        let room = height.saturating_sub(header_rows + footer_rows).max(1);
        let pages = page_ranges(&entries, columns, room);
        let page = pages
            .iter()
            .position(|range| range.contains(&selected))
            .unwrap_or(0);
        let range = pages[page].clone();
        let mut drawn = header_rows + footer_rows;
        queue!(stdout, Print(prompt), Print("\r\n"))?;
        for index in range {
            let text = entries[index];
            let shortened;
            let text = if menu_entry_rows(text, columns) > room {
                shortened = truncate_line(text, columns.saturating_sub(2));
                shortened.as_str()
            } else {
                text
            };
            drawn += menu_entry_rows(text, columns);
            let prefix = if index == selected { "> " } else { "  " };
            if index == selected && highlight {
                queue!(stdout, SetAttribute(Attribute::Reverse))?;
            }
            queue!(stdout, Print(prefix), Print(text))?;
            if index == selected && highlight {
                queue!(stdout, SetAttribute(Attribute::Reset))?;
            }
            queue!(stdout, Print("\r\n"))?;
        }
        if footer {
            queue!(stdout, Print(dim(keys)), Print("\r\n"))?;
        }
        stdout.flush()?;
        displayed_rows = drawn.min(usize::from(u16::MAX)) as u16;

        let key = loop {
            match event::read()? {
                Event::Resize(_, _) => break None,
                Event::Key(key) if key.kind != KeyEventKind::Release => break Some(key),
                _ => {}
            }
        };
        let Some(key) = key else { continue };
        if is_cancel_key(key) || key.code == KeyCode::Enter {
            clear_selector(&mut stdout, displayed_rows)?;
            return Ok(if is_cancel_key(key) {
                None
            } else {
                selected.checked_sub(offset)
            });
        }
        selected = match key.code {
            KeyCode::Up => cycle_selection(selected, entries.len(), true),
            KeyCode::Down => cycle_selection(selected, entries.len(), false),
            KeyCode::PageUp => pages[page.saturating_sub(1)].start,
            KeyCode::PageDown => pages[(page + 1).min(pages.len() - 1)].start,
            KeyCode::Home => 0,
            KeyCode::End => entries.len() - 1,
            _ => selected,
        };
    }
}

fn menu_entry_rows(label: &str, columns: usize) -> usize {
    wrapped_rows(&format!("  {label}"), columns)
}

fn page_ranges(entries: &[&str], columns: usize, budget: usize) -> Vec<std::ops::Range<usize>> {
    let mut pages = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (i, entry) in entries.iter().enumerate() {
        let needed = menu_entry_rows(entry, columns).min(budget);
        if used + needed > budget {
            pages.push(start..i);
            start = i;
            used = 0;
        }
        used += needed;
    }
    pages.push(start..entries.len());
    pages
}

fn truncate_line(text: &str, columns: usize) -> String {
    if columns == 0 {
        return String::new();
    }
    let mut used = 0;
    let mut shortened = strip_ansi(text)
        .chars()
        .take_while(|ch| {
            used += ch.width().unwrap_or(0);
            used < columns
        })
        .collect::<String>();
    shortened.push('…');
    shortened
}

pub fn menu_rendered_rows(prompt: &str, labels: &[String], columns: u16, with_exit: bool) -> u16 {
    let columns = usize::from(columns.max(1));
    let mut rows = wrapped_rows(prompt, columns);
    if with_exit {
        rows = rows.saturating_add(wrapped_rows(
            if zh() {
                "> 不做更改"
            } else {
                "> No changes"
            },
            columns,
        ));
    }
    for label in labels {
        rows = rows.saturating_add(wrapped_rows(&format!("  {label}"), columns));
    }
    rows.min(usize::from(u16::MAX)) as u16
}

pub fn wrapped_rows(text: &str, columns: usize) -> usize {
    let columns = columns.max(1);
    let mut rows = 1;
    let mut used = 0;
    for ch in strip_ansi(text).chars() {
        if ch == '\n' {
            rows += 1;
            used = 0;
            continue;
        }
        let width = ch.width().unwrap_or(0).min(columns);
        if used + width > columns {
            rows += 1;
            used = 0;
        }
        used += width;
    }
    rows
}

pub fn visible_width(text: &str) -> usize {
    UnicodeWidthStr::width(strip_ansi(text).as_str())
}

fn strip_ansi(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut plain = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'[') {
            index += 2;
            while index < bytes.len() {
                let byte = bytes[index];
                index += 1;
                if (0x40..=0x7e).contains(&byte) {
                    break;
                }
            }
            continue;
        }
        let Some(ch) = text[index..].chars().next() else {
            break;
        };
        plain.push(ch);
        index += ch.len_utf8();
    }
    plain
}

pub fn is_cancel_key(key: KeyEvent) -> bool {
    key.code == KeyCode::Esc
        || (key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C')))
}

pub fn clear_selector(stdout: &mut impl Write, displayed_rows: u16) -> io::Result<()> {
    queue!(
        stdout,
        cursor::MoveUp(displayed_rows),
        cursor::MoveToColumn(0),
        Clear(ClearType::FromCursorDown)
    )?;
    stdout.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_wide_labels_and_accounts_for_each_visible_row_when_paging() {
        assert_eq!(wrapped_rows("a界a界a", 2), 5);
        let entries = ["返回", "账号甲（套餐）", "账号乙（套餐）", "账号丙（套餐）"];
        assert_eq!(page_ranges(&entries, 12, 3), vec![0..2, 2..3, 3..4]);
    }
}
