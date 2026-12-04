use crate::{dim, field, label, one_line, paint, separator, unavailable_usage, usage_value, zh};
use cas_core::{AccountChoice, Cas, CasError, CurrentAccount, UsageWindow};
use chrono::{DateTime, Local, Utc};
use crossterm::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountSelectionMode {
    General,
    Switch,
    Remove,
}

pub fn is_selected_active(choice: &AccountChoice, current: &CurrentAccount) -> bool {
    current
        .account
        .as_ref()
        .is_some_and(|active| active.id == choice.account.id)
}

pub fn format_account_choice_for_action(
    choice: &AccountChoice,
    current: Option<&CurrentAccount>,
    mode: AccountSelectionMode,
) -> String {
    let is_active = current.is_some_and(|current| is_selected_active(choice, current));
    if !is_active || mode == AccountSelectionMode::General {
        return format_account_choice(choice);
    }
    let marker = if mode == AccountSelectionMode::Remove {
        if zh() {
            "[锁定·当前生效] "
        } else {
            "[LOCKED·ACTIVE] "
        }
    } else if zh() {
        "[当前生效] "
    } else {
        "[ACTIVE] "
    };

    let mut active_choice = choice.clone();
    if let Some(plan) = current.and_then(|current| current.plan_type.as_ref()) {
        active_choice.auth_type = Some(plan.clone());
    }
    format!(
        "{}{}",
        paint(
            marker,
            if mode == AccountSelectionMode::Remove {
                Color::Yellow
            } else {
                Color::Green
            }
        ),
        format_account_choice(&active_choice)
    )
}

pub fn refresh_account_choices(
    cas: &Cas,
    accounts: &[AccountChoice],
) -> cas_core::Result<Vec<AccountChoice>> {
    let ids: Vec<_> = accounts
        .iter()
        .map(|account| account.account.id.clone())
        .collect();
    let _ = cas.status_ids(&ids)?;

    let refreshed = cas.account_choices()?;
    let by_id: std::collections::HashMap<_, _> = refreshed
        .into_iter()
        .map(|choice| (choice.account.id.clone(), choice))
        .collect();
    accounts
        .iter()
        .map(|choice| {
            by_id.get(&choice.account.id).cloned().ok_or_else(|| {
                CasError::Verification(format!(
                    "account disappeared while refreshing selector: {}",
                    choice.account.id
                ))
            })
        })
        .collect()
}

pub fn format_account_choice(choice: &AccountChoice) -> String {
    let account = &choice.account;
    let email = account.email.as_deref().unwrap_or(if zh() {
        "<未知邮箱>"
    } else {
        "<unknown-email>"
    });
    let auth_type = choice
        .auth_type
        .as_deref()
        .unwrap_or(if zh() { "未知" } else { "unknown" });
    let refresh = choice
        .token_last_refresh_millis
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .map(|timestamp| timestamp.format("%Y-%m-%d %H:%M:%SZ").to_string())
        .unwrap_or_else(|| {
            if zh() {
                "未知".into()
            } else {
                "unknown".into()
            }
        });
    let workspace =
        account
            .account_id
            .as_deref()
            .unwrap_or(if zh() { "未知" } else { "unknown" });
    let alias = account
        .alias
        .as_deref()
        .filter(|alias| !alias.trim().is_empty())
        .map(|alias| {
            let key = if zh() { "别名" } else { "alias" };
            format!(
                "{}{}{}{}",
                label(key),
                dim("="),
                paint(one_line(alias), Color::Yellow),
                separator()
            )
        })
        .unwrap_or_default();
    let usage = account
        .last_status
        .as_ref()
        .map(|status| {
            let five = status
                .five_hour
                .as_ref()
                .map(|window| format_usage_window(if zh() { "5小时" } else { "5h" }, window))
                .unwrap_or_else(|| unavailable_usage(if zh() { "5小时" } else { "5h" }));
            let long = status
                .long_window
                .as_ref()
                .map(|window| {
                    let label = if zh() {
                        match window.label() {
                            "week" => "周",
                            "30d" => "30天",
                            _ => "长期",
                        }
                    } else {
                        window.label()
                    };
                    format_usage_window(label, window)
                })
                .unwrap_or_else(|| unavailable_usage(if zh() { "周/30天" } else { "week/30d" }));
            format!("{five}{}{long}", separator())
        })
        .unwrap_or_else(|| {
            format!(
                "{}{}{}",
                unavailable_usage(if zh() { "5小时" } else { "5h" }),
                separator(),
                unavailable_usage(if zh() { "周/30天" } else { "week/30d" })
            )
        });
    let email = paint(one_line(email), Color::White);
    let auth_type = field(
        if zh() { "套餐" } else { "plan" },
        &one_line(auth_type),
        Color::Blue,
    );
    let refresh = dim(refresh);
    let workspace = paint(one_line(workspace), Color::Magenta);
    let refresh_field = format!(
        "{}{}{}",
        label(if zh() { "凭据" } else { "token" }),
        dim("="),
        refresh
    );
    let workspace_field = format!(
        "{}{}{}",
        label(if zh() { "账号ID" } else { "account ID" }),
        dim("="),
        workspace
    );
    format!(
        "{alias}{email}{}{auth_type}{}{usage}{}{refresh_field}{}{workspace_field}",
        separator(),
        separator(),
        separator(),
        separator(),
    )
}

pub fn format_usage_window(label_text: &str, window: &UsageWindow) -> String {
    let reset = window
        .resets_at
        .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0))
        .map(|timestamp| {
            timestamp
                .with_timezone(&Local)
                .format("%m-%d %H:%M")
                .to_string()
        });
    match (zh(), reset) {
        (true, Some(reset)) => {
            format!(
                "{}{}{}{}",
                label(label_text),
                dim("="),
                usage_value(window.remaining_percent),
                dim(format!("（刷新 {reset}）"))
            )
        }
        (false, Some(reset)) => {
            format!(
                "{}{}{}{}",
                label(label_text),
                dim("="),
                usage_value(window.remaining_percent),
                dim(format!(" (resets {reset})"))
            )
        }
        _ => format!(
            "{}{}{}",
            label(label_text),
            dim("="),
            usage_value(window.remaining_percent)
        ),
    }
}

pub fn format_current_auth(current: &cas_core::CurrentAccount) -> String {
    let Some(identity) = current.identity.as_ref() else {
        return if zh() {
            "当前 auth：无".into()
        } else {
            "active auth: none".into()
        };
    };

    let name = current
        .account
        .as_ref()
        .map(|account| account.display_name())
        .unwrap_or_else(|| identity.display_name());
    let workspace = identity
        .account_id
        .as_deref()
        .or_else(|| {
            current
                .account
                .as_ref()
                .and_then(|account| account.account_id.as_deref())
        })
        .unwrap_or(if zh() { "未知" } else { "unknown" });
    let plan = current
        .plan_type
        .as_deref()
        .unwrap_or(if zh() { "未知" } else { "unknown" });

    if zh() {
        let unmanaged = if current.managed {
            ""
        } else {
            "（未纳入 CAS）"
        };
        format!(
            "{}{}{}{}{}{}{}{}",
            label("当前 auth："),
            paint(one_line(&name), Color::White),
            dim(" ["),
            field("账号ID", &one_line(workspace), Color::Magenta),
            separator(),
            field("套餐", &one_line(plan), Color::Blue),
            dim("]"),
            if unmanaged.is_empty() {
                String::new()
            } else {
                paint(unmanaged, Color::Yellow)
            }
        )
    } else {
        let unmanaged = if current.managed {
            ""
        } else {
            " (not managed by CAS)"
        };
        format!(
            "{}{}{}{}{}{}{}{}",
            label("active auth: "),
            paint(one_line(&name), Color::White),
            dim(" ["),
            field("account ID", &one_line(workspace), Color::Magenta),
            separator(),
            field("plan", &one_line(plan), Color::Blue),
            dim("]"),
            if unmanaged.is_empty() {
                String::new()
            } else {
                paint(unmanaged, Color::Yellow)
            }
        )
    }
}
