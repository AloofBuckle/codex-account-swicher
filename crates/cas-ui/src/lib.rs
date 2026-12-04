mod account;
mod menu;

pub use account::{
    AccountSelectionMode, format_account_choice, format_account_choice_for_action,
    format_current_auth, format_usage_window, is_selected_active, refresh_account_choices,
};
pub use menu::{
    RawModeGuard, clear_selector, cycle_selection, is_cancel_key, menu_rendered_rows, select_menu,
    select_menu_from, visible_width, wrapped_rows,
};

use crossterm::style::{Color, Stylize, style};
use std::io::{self, IsTerminal};

pub fn zh() -> bool {
    cas_core::ui_is_chinese()
}

pub fn color_enabled() -> bool {
    io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").ok().as_deref() != Some("dumb")
}

pub fn paint(text: impl AsRef<str>, color: Color) -> String {
    let text = text.as_ref();
    if color_enabled() {
        format!("{}", style(text).with(color))
    } else {
        text.to_owned()
    }
}

pub fn label(text: impl AsRef<str>) -> String {
    paint(text, Color::Cyan)
}

pub fn dim(text: impl AsRef<str>) -> String {
    paint(text, Color::DarkGrey)
}

pub fn separator() -> String {
    dim(" | ")
}

pub fn usage_color(percent: i32) -> Color {
    let percent = percent.clamp(0, 100);
    let (r, g) = if percent <= 50 {
        (255, ((percent * 255 + 25) / 50) as u8)
    } else {
        ((((100 - percent) * 255 + 25) / 50) as u8, 255)
    };
    Color::Rgb { r, g, b: 0 }
}

pub fn usage_value(percent: i32) -> String {
    paint(format!("{percent}%"), usage_color(percent))
}

pub fn unavailable_usage(label_text: &str) -> String {
    let value = if zh() { "不可用" } else { "unavailable" };
    format!("{}{}{}", label(label_text), dim("="), dim(value))
}

pub fn field(label_text: &str, value: &str, color: Color) -> String {
    format!("{}{}{}", label(label_text), dim("="), paint(value, color))
}

pub fn count_field(label_text: &str, value: impl std::fmt::Display, color: Color) -> String {
    field(label_text, &value.to_string(), color)
}

pub fn tr(zh_text: &'static str, en_text: &'static str) -> &'static str {
    if zh() { zh_text } else { en_text }
}

pub fn one_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}
