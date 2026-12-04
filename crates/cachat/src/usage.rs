use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub written: Option<u64>,
    pub output: Option<u64>,
    pub reasoning: Option<u64>,
    pub total: Option<u64>,
    pub searches: Option<u64>,
    pub image_tokens: Option<u64>,
}

impl Usage {
    pub fn from_response(usage: Option<&Value>, tools: Option<&Value>) -> Self {
        let get = |path| {
            usage
                .and_then(|data| data.pointer(path))
                .and_then(Value::as_u64)
        };
        let tool = |path| {
            tools
                .and_then(|data| data.pointer(path))
                .and_then(Value::as_u64)
        };
        Self {
            input: get("/input_tokens"),
            cached: get("/input_tokens_details/cached_tokens"),
            written: get("/input_tokens_details/cache_write_tokens"),
            output: get("/output_tokens"),
            reasoning: get("/output_tokens_details/reasoning_tokens"),
            total: get("/total_tokens"),
            searches: tool("/web_search/num_requests"),
            image_tokens: tool("/image_gen/total_tokens"),
        }
    }

    pub fn accumulate(&mut self, other: &Self) {
        fn add(left: Option<u64>, right: Option<u64>) -> Option<u64> {
            left.zip(right).map(|(a, b)| a.saturating_add(b))
        }
        self.input = add(self.input, other.input);
        self.cached = add(self.cached, other.cached);
        self.written = add(self.written, other.written);
        self.output = add(self.output, other.output);
        self.reasoning = add(self.reasoning, other.reasoning);
        self.total = add(self.total, other.total);
        self.searches = add(self.searches, other.searches);
        self.image_tokens = add(self.image_tokens, other.image_tokens);
    }

    pub fn zero() -> Self {
        Self {
            input: Some(0),
            cached: Some(0),
            written: Some(0),
            output: Some(0),
            reasoning: Some(0),
            total: Some(0),
            searches: Some(0),
            image_tokens: Some(0),
        }
    }
}

pub fn print_account_quota(cas: &cas_core::Cas, account: &mut cas_core::AccountRecord) {
    use cas_ui::{
        dim, field, format_usage_window, label, one_line, separator, tr, unavailable_usage,
    };
    use crossterm::style::Color;

    let snapshot = match cas.status_id(&account.id) {
        Ok(status) if status.snapshot.error.is_none() => {
            account.last_status = Some(status.snapshot);
            account.last_status.clone()
        }
        _ => {
            println!(
                "{}",
                dim(tr(
                    "实时额度查询失败，以下是已保存的状态。",
                    "Quota refresh failed. Showing saved status."
                ))
            );
            account.last_status.clone()
        }
    };
    let mut fields = vec![cas_ui::paint(
        one_line(&account.display_name()),
        Color::White,
    )];
    if let Some(id) = &account.account_id {
        fields.push(field(
            tr("账号ID", "account ID"),
            &one_line(id),
            Color::Magenta,
        ));
    }
    if let Some(plan) = snapshot.as_ref().and_then(|data| data.plan_type.as_deref()) {
        fields.push(field(tr("套餐", "plan"), &one_line(plan), Color::Blue));
    }
    let balance_label = tr("点数余额", "credit balance");
    fields.push(
        match snapshot.as_ref().and_then(|s| s.credit_balance.as_ref()) {
            Some(cas_core::CreditBalance::Amount(amount)) => {
                field(balance_label, &one_line(amount), Color::Green)
            }
            Some(cas_core::CreditBalance::Unlimited) => {
                field(balance_label, tr("不限", "unlimited"), Color::Green)
            }
            None => field(balance_label, tr("未提供", "unreported"), Color::DarkGrey),
        },
    );
    let five_hour = tr("5小时", "5h");
    fields.push(
        snapshot
            .as_ref()
            .and_then(|s| s.five_hour.as_ref())
            .map_or_else(
                || unavailable_usage(five_hour),
                |window| format_usage_window(five_hour, window),
            ),
    );
    fields.push(
        snapshot
            .as_ref()
            .and_then(|s| s.long_window.as_ref())
            .map_or_else(
                || unavailable_usage(tr("长期", "long window")),
                |window| {
                    let name = match window.label() {
                        "week" => tr("周", "week"),
                        "30d" => tr("30天", "30d"),
                        _ => tr("长期", "long window"),
                    };
                    format_usage_window(name, window)
                },
            ),
    );
    println!(
        "{}  {}",
        label(tr("当前账号剩余额度", "Current account quota remaining")),
        fields.join(&separator())
    );
}
