mod compose;
mod markdown;
mod preferences;
mod session;
mod tui;
mod usage;

use cas_core::chat::{
    ChatClient, ChatModel, ChatRequest, ChatResponse, ChatStatus, ChatStreamEvent, ChatTools,
    Recovery, SpeedMode, StreamFailure, ToolMode,
};
use cas_core::{AccountRecord, Cas};
use cas_ui::{
    AccountSelectionMode, dim, field, format_account_choice_for_action, format_current_auth, label,
    one_line, paint, refresh_account_choices, separator, tr,
};
use clap::Parser;
use crossterm::style::Color;
use preferences::ModelPreferences;
use serde_json::{Value, json};
use session::{Session, Store, Turn, is_compaction};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;
use usage::Usage;

const HELP: &str = "/models  choose an upstream model    /effort  choose reasoning effort\n\
/compact  compact the current context    /resume  reopen a session\n\
/rename [title]  rename this session     /new  start a new session\n\
/delete  choose and delete a session\n\
/image PATH  insert an image tag        /draw PROMPT  require an image for one turn\n\
/draw [must|optional|disable]  choose an image generation mode\n\
/usage  last turn, this run, and account quota\n\
/search [must|optional|disable]  choose a web search mode\n\
/summary [mode]  choose a reasoning summary mode\n\
/speed [standard|fast|ultrafast]  choose response speed\n\
/fast  toggle Fast                    /ultrafast  toggle Ultrafast\n\
/quit  exit\n\
Ctrl+V pastes the clipboard at the cursor. Shift+Enter inserts a newline when supported by the terminal.\n\
Cache hits are reported by the server and may be zero for short chats.";

const HELP_ZH: &str = "/models  刷新并选择模型      /effort  选择推理档位\n\
/compact  压缩当前上下文     /resume  恢复会话\n\
/rename [标题]  重命名会话   /new  开始新会话\n\
/delete  列出并删除会话\n\
/image 路径  插入图片标签     /draw 提示词  仅本轮强制生图\n\
/draw [must|optional|disable]  选择生图模式\n\
/usage  上一轮、本次启动用量和账号额度\n\
/search [must|optional|disable]  选择网页搜索模式\n\
/summary [档位]  选择思考总结档位\n\
/speed [standard|fast|ultrafast]  选择响应速度\n\
/fast  切换 Fast              /ultrafast  切换 Ultrafast\n\
/quit  退出\n\
Ctrl+V 在光标处粘贴；终端支持时可用 Shift+Enter 换行。\n\
缓存命中率取自上游，短对话可能为 0。";

const DRAW_HELP: &str = "/image PATH  attach a reference image    /resume  reopen a session\n\
/rename [title]  rename this session     /new  start a new session\n\
/delete  choose and delete a session\n\
/usage  account quota                   /quit  exit\n\
Enter a prompt to generate an image. Paste images with Ctrl+V or attach them with /image to edit them.";

const DRAW_HELP_ZH: &str = "/image 路径  添加参考图     /resume  恢复会话\n\
/rename [标题]  重命名会话   /new  开始新会话\n\
/delete  列出并删除会话\n\
/usage  查看账号额度        /quit  退出\n\
输入提示词即可生图。通过 Ctrl+V 或 /image 添加参考图后，提交提示词可编辑图片。";

type AppResult<T> = Result<T, Box<dyn std::error::Error>>;

const VERSION: &str = match (
    env!("CARGO_PKG_VERSION_PATCH").as_bytes(),
    env!("CARGO_PKG_VERSION_PRE").as_bytes(),
) {
    (b"0", b"") => concat!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        ".",
        env!("CARGO_PKG_VERSION_MINOR")
    ),
    _ => env!("CARGO_PKG_VERSION"),
};

#[derive(Parser)]
#[command(version = VERSION, about = "Codex Account Chat using saved CAS logins")]
struct Args {
    /// Saved CAS account ID or unambiguous email prefix.
    #[arg(long)]
    account: Option<String>,
    /// Initial upstream model ID.
    #[arg(long)]
    model: Option<String>,
    /// Initial reasoning effort. Available levels come from the model catalog.
    #[arg(long)]
    effort: Option<String>,
    /// Initial speed: standard, fast, or ultrafast (requires catalog support).
    #[arg(long, alias = "service-tier")]
    speed: Option<SpeedMode>,
    /// Generate or edit images directly with the Codex Images API.
    #[arg(long, conflicts_with_all = ["model", "effort", "speed"])]
    draw: bool,
}

struct App {
    cas: Cas,
    store: Store,
    preferences_path: PathBuf,
    account: AccountRecord,
    client: ChatClient,
    model: Option<ChatModel>,
    effort: Option<String>,
    summary: Option<String>,
    speed: SpeedMode,
    tools: ChatTools,
    session: Option<Session>,
    images: compose::Attachments,
    draft: compose::Draft,
    running: Option<RunningTurn>,
    queue: VecDeque<Action>,
    opened_usage: Usage,
}

enum Action {
    Request(PendingRequest),
    New,
    Resume,
    Delete,
}

struct PendingRequest {
    title: String,
    message: Option<Value>,
    images: Vec<compose::Attachment>,
    kind: RequestKind,
}

enum RequestKind {
    Responses(ChatTools),
    Image,
}

struct RunningTurn {
    turn: Turn,
    compact: bool,
    incoming: Receiver<StreamUpdate>,
    renderer: tui::StreamRenderer,
    last_partial_reply: String,
}

enum StreamUpdate {
    Event(Value, Instant),
    Interrupted(StreamFailure),
    Done(cas_core::Result<ChatResponse>),
}

fn main() {
    if let Err(error) = run(Args::parse()) {
        eprintln!("cachat: {}", tui::clean(&error.to_string()));
        std::process::exit(1);
    }
}

fn run(args: Args) -> AppResult<()> {
    let cas = Cas::discover()?;
    let Some(account) = choose_account(&cas, args.account.as_deref())? else {
        return Ok(());
    };
    let client = ChatClient::new(cas.clone(), account.id.clone())?;
    let chat_home = cas.paths().chat_home()?;
    let preferences_path = chat_home.join("config.toml");
    let (model, effort, summary, speed) = if args.draw {
        (None, None, None, SpeedMode::Standard)
    } else {
        let (model, effort, summary, speed) = initial_chat_settings(
            &client,
            &preferences_path,
            args.model.as_deref(),
            args.effort,
            args.speed,
        )?;
        (Some(model), effort, summary, speed)
    };
    let store = Store::new(&chat_home)?;
    let mut app = App {
        cas,
        store,
        preferences_path,
        account,
        client,
        model,
        effort,
        summary,
        speed,
        tools: if args.draw {
            ChatTools::NONE
        } else {
            ChatTools::default()
        },
        session: None,
        images: compose::Attachments::default(),
        draft: compose::Draft::default(),
        running: None,
        queue: VecDeque::new(),
        opened_usage: Usage::zero(),
    };
    app.describe();
    let (hint, prompt) = if args.draw {
        (
            tr(
                "输入描述即可生图，附上参考图可编辑。Ctrl+V 粘贴图片，/help 查看命令。",
                "Enter a prompt to generate an image. Attach an image to edit it. Ctrl+V pastes images. /help lists commands.",
            ),
            tr("描述 › ", "prompt> "),
        )
    } else {
        (
            tr(
                "回复生成时也可输入消息或命令，Ctrl+V 粘贴图片，/help 查看命令。",
                "Type messages or commands while a reply streams. Ctrl+V pastes images. /help lists commands.",
            ),
            tr("你 › ", "you> "),
        )
    };
    println!("{}", dim(hint));
    let prompt = paint(prompt, Color::Green);
    let interactive = tui::interactive();
    loop {
        while app.running.is_none() {
            let Some(action) = app.queue.pop_front() else {
                break;
            };
            if let Err(error) = app.execute_action(action) {
                report_error(&*error);
            }
        }
        let mut draft = std::mem::take(&mut app.draft);
        let mut images = std::mem::take(&mut app.images);
        let input = compose::input(&prompt, &mut draft, &mut images, || app.refresh());
        app.draft = draft;
        app.images = images;
        let input = match input {
            Ok(compose::Input::Submitted(line)) => line,
            Ok(compose::Input::QueueReady) => continue,
            Ok(compose::Input::Closed) => break,
            Err(error) => {
                app.abort_running()?;
                return Err(error.into());
            }
        };
        if let Some(running) = app.running.as_mut() {
            running.renderer.break_line();
        }
        if input.trim().is_empty() {
            continue;
        }
        match app.command(&input) {
            Ok(true) => break,
            Ok(false) => {}
            Err(error) => report_error(&*error),
        }
        if !interactive {
            app.wait_for_turn()?;
        }
    }
    app.abort_running()?;
    Ok(())
}

fn initial_chat_settings(
    client: &ChatClient,
    preferences_path: &Path,
    requested_model: Option<&str>,
    requested_effort: Option<String>,
    requested_speed: Option<SpeedMode>,
) -> AppResult<(ChatModel, Option<String>, Option<String>, SpeedMode)> {
    let catalog = client.models()?;
    let stored = ModelPreferences::load(preferences_path)?;
    let saved_model = stored
        .model
        .as_deref()
        .filter(|&id| catalog.iter().any(|m| m.id == id));
    let model = select_model(&catalog, requested_model.or(saved_model))?.clone();
    let mut effort = stored
        .effort
        .filter(|value| saved_model == Some(model.id.as_str()) && model.efforts.contains(value))
        .or_else(|| default_effort(&model));
    let summary = compatible_summary(
        &model,
        stored.model.as_deref().unwrap_or(""),
        stored.summary,
    );
    let speed = if let Some(speed) = requested_speed {
        validate_speed(&model, speed)?;
        speed
    } else {
        compatible_speed(&model, stored.service_tier)
    };
    let save_preferences = stored.model.is_none()
        || requested_model.is_some()
        || requested_effort.is_some()
        || requested_speed.is_some();
    if let Some(value) = requested_effort {
        if !model.efforts.contains(&value) {
            return Err(io::Error::other(format!(
                "{} advertises these efforts: {}",
                model.id,
                model.efforts.join(", ")
            ))
            .into());
        }
        effort = Some(value);
    }
    if save_preferences {
        ModelPreferences::save(
            preferences_path,
            &model.id,
            effort.as_deref(),
            summary.as_deref(),
            speed,
        )?;
    }
    Ok((model, effort, summary, speed))
}

fn report_error(error: &dyn std::error::Error) {
    eprintln!("cachat: {}", tui::clean(&error.to_string()));
}

fn choose_account(cas: &Cas, selector: Option<&str>) -> AppResult<Option<AccountRecord>> {
    let mut choices = cas.account_choices()?;
    if let Some(selector) = selector {
        let selector = selector.to_lowercase();
        choices.retain(|choice| {
            let account = &choice.account;
            account.id == selector
                || account
                    .email
                    .as_ref()
                    .is_some_and(|email| email.to_lowercase().starts_with(&selector))
        });
    }
    if choices.is_empty() {
        let msg = if selector.is_some() {
            tr(
                "没有匹配的 CAS 账号",
                "No saved CAS account matches the selector.",
            )
        } else {
            tr(
                "没有已保存的账号。请运行 cas login 登录，或运行 cas import 导入。",
                "No saved CAS account. Run cas login or cas import.",
            )
        };
        return Err(io::Error::other(msg).into());
    }
    if choices.len() == 1 {
        return Ok(choices.pop().map(|choice| choice.account));
    }
    if selector.is_none() && !tui::interactive() {
        return cas
            .current_account()?
            .account
            .filter(|a| choices.iter().any(|choice| choice.account.id == a.id))
            .map(Some)
            .ok_or_else(|| {
                io::Error::other(tr(
                    "请用 --account 选择已保存的账号",
                    "Choose a saved account with --account.",
                ))
                .into()
            });
    }
    if tui::interactive() {
        print!(
            "{}",
            dim(tr("正在刷新账号额度…", "Refreshing account usage…"))
        );
        io::stdout().flush()?;
        let refreshed = refresh_account_choices(cas, &choices);
        print!("\r\x1b[2K");
        match refreshed {
            Ok(refreshed) => choices = refreshed,
            Err(_) => println!(
                "{}",
                dim(tr(
                    "额度刷新失败，显示已保存的状态。",
                    "Usage refresh failed. Showing saved status."
                ))
            ),
        }
    }
    let current = cas.current_account().ok();
    if let Some(current) = &current {
        println!("{}", format_current_auth(current));
    }
    let selected = current
        .as_ref()
        .and_then(|c| c.account.as_ref())
        .and_then(|a| choices.iter().position(|choice| choice.account.id == a.id))
        .unwrap_or(0);
    let labels: Vec<_> = choices
        .iter()
        .map(|choice| {
            let mut row = format_account_choice_for_action(
                choice,
                current.as_ref(),
                AccountSelectionMode::Switch,
            );
            let account = &choice.account;
            if choices.iter().any(|other| {
                other.account.id != account.id
                    && other.account.email == account.email
                    && other.account.account_id == account.account_id
            }) {
                row.push_str(&separator());
                row.push_str(&field("CAS ID", &one_line(&account.id), Color::Magenta));
            }
            row
        })
        .collect();
    Ok(tui::select(
        &label(tr("选择对话账号", "Choose a chat account")),
        &labels,
        selected,
    )?
    .map(|i| choices.remove(i).account))
}

fn select_model<'a>(models: &'a [ChatModel], requested: Option<&str>) -> io::Result<&'a ChatModel> {
    if let Some(id) = requested {
        return models.iter().find(|m| m.id == id).ok_or_else(|| {
            io::Error::other(format!(
                "model {id} is absent from the active account model catalog"
            ))
        });
    }
    models
        .first()
        .ok_or_else(|| io::Error::other("the active account model catalog is empty"))
}

fn default_effort(model: &ChatModel) -> Option<String> {
    model
        .default_effort
        .as_ref()
        .filter(|value| model.efforts.contains(value))
        .or_else(|| model.efforts.first())
        .cloned()
}

fn compatible_summary(
    model: &ChatModel,
    previous_model: &str,
    selection: Option<String>,
) -> Option<String> {
    selection.filter(|mode| {
        model.supports_reasoning_summary
            && (model.summary_options.contains(mode)
                || (model.id == previous_model && model.summary_options.is_empty()))
    })
}

fn validate_speed(model: &ChatModel, speed: SpeedMode) -> io::Result<()> {
    if model.supports_speed(speed) {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{}: {} {}. {}: {}",
        one_line(&model.id),
        tr("上游未声明支持", "catalog does not advertise"),
        speed.name(),
        tr("可选速度", "Available speeds"),
        speed_options(model)
            .iter()
            .map(|mode| mode.name())
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

fn speed_options(model: &ChatModel) -> Vec<SpeedMode> {
    SpeedMode::ALL
        .into_iter()
        .filter(|&speed| model.supports_speed(speed))
        .collect()
}

fn compatible_speed(model: &ChatModel, speed: SpeedMode) -> SpeedMode {
    if validate_speed(model, speed).is_ok() {
        speed
    } else {
        eprintln!(
            "{}: {} {}. {}",
            one_line(&model.id),
            tr("上游未声明支持", "catalog does not advertise"),
            speed.name(),
            tr("改用 standard。", "Using standard instead.")
        );
        SpeedMode::Standard
    }
}

impl App {
    fn chat_model(&self) -> AppResult<&ChatModel> {
        self.model.as_ref().ok_or_else(|| {
            io::Error::other(tr(
                "此命令用于普通聊天。运行 cachat 进入普通聊天。",
                "This command is available in chat mode. Run cachat to open chat.",
            ))
            .into()
        })
    }

    fn describe(&self) {
        let mut fields = vec![field(
            tr("账号", "account"),
            &one_line(&self.account.display_name()),
            Color::White,
        )];
        if let Some(model) = &self.model {
            fields.extend([
                field(tr("模型", "model"), &one_line(&model.id), Color::Blue),
                field(
                    tr("推理档位", "effort"),
                    &one_line(
                        self.effort
                            .as_deref()
                            .unwrap_or(tr("上游默认", "upstream default")),
                    ),
                    Color::Yellow,
                ),
                field(tr("上下文上限", "context"), &window(model), Color::Magenta),
                field(
                    tr("请求速度", "requested speed"),
                    self.speed.name(),
                    Color::Yellow,
                ),
                field(
                    tr("思考总结", "summary"),
                    self.summary
                        .as_deref()
                        .unwrap_or(tr("上游默认", "upstream default")),
                    Color::Yellow,
                ),
                self.search_mode_field(),
                self.draw_mode_field(),
            ]);
        } else {
            fields.push(field(
                tr("生图模型", "image model"),
                tr("上游默认", "upstream default"),
                Color::Blue,
            ));
        }
        if let Some(account_id) = self.account.account_id.as_deref() {
            fields.push(field(
                tr("账号ID", "account ID"),
                &one_line(account_id),
                Color::Magenta,
            ));
        }
        println!("{}", fields.join(&separator()));
    }

    fn search_mode_field(&self) -> String {
        let mode = self.tools.search_mode;
        let color = match mode {
            ToolMode::Must => Color::Yellow,
            ToolMode::Optional
                if self
                    .model
                    .as_ref()
                    .is_some_and(|model| model.supports_web_search) =>
            {
                Color::Green
            }
            _ => Color::DarkGrey,
        };
        field(tr("网页搜索", "web search"), mode.name(), color)
    }

    fn draw_mode_field(&self) -> String {
        let mode = self.tools.draw_mode;
        let color = match mode {
            ToolMode::Must => Color::Yellow,
            ToolMode::Optional => Color::Green,
            ToolMode::Disable => Color::DarkGrey,
        };
        field(tr("生图", "image generation"), mode.name(), color)
    }

    fn set_search_mode(&mut self, argument: &str) -> AppResult<()> {
        self.chat_model()?;
        if let Some(mode) = select_tool_mode(
            "/search",
            argument,
            tr("选择网页搜索模式", "Web search mode"),
            self.tools.search_mode,
            [
                tr("强制搜索", "Require web search"),
                tr("按需搜索", "Search when appropriate"),
                tr("关闭搜索", "Disable web search"),
            ],
        )? {
            self.set_tool_modes(ChatTools {
                search_mode: mode,
                ..self.tools
            })?;
            println!("{}", self.search_mode_field());
        }
        Ok(())
    }

    fn set_draw_mode(&mut self, argument: &str) -> AppResult<()> {
        self.chat_model()?;
        if let Some(mode) = select_tool_mode(
            "/draw",
            argument,
            tr("选择生图模式", "Image generation mode"),
            self.tools.draw_mode,
            [
                tr("启用生图，强制调用", "Require image generation"),
                tr(
                    "启用生图，由模型决定是否调用",
                    "Allow image generation when appropriate",
                ),
                tr("禁用生图", "Disable image generation"),
            ],
        )? {
            self.set_tool_modes(ChatTools {
                draw_mode: mode,
                ..self.tools
            })?;
            println!("{}", self.draw_mode_field());
        }
        Ok(())
    }

    fn set_speed(&mut self, argument: &str, toggle: Option<SpeedMode>) -> AppResult<()> {
        let previous = self.chat_model()?;
        // Refresh account/model capabilities just as /effort does.
        let catalog = self.client.models()?;
        let model = select_model(&catalog, Some(&previous.id))?.clone();
        let options = speed_options(&model);
        let speed = if let Some(mode) = toggle {
            if !argument.is_empty() {
                return Err(io::Error::other(tr(
                    "请使用 /speed 选择速度。",
                    "Use /speed to select a speed.",
                ))
                .into());
            }
            if self.speed == mode {
                SpeedMode::Standard
            } else {
                mode
            }
        } else if !argument.is_empty() {
            argument.parse::<SpeedMode>().map_err(io::Error::other)?
        } else {
            let labels = options
                .iter()
                .map(|mode| {
                    let description = match mode {
                        SpeedMode::Standard => tr(
                            "普通速度，不指定加速档位",
                            "Standard; no accelerated tier requested",
                        ),
                        SpeedMode::Fast => {
                            tr("加速，消耗更多额度", "Higher speed; increased usage")
                        }
                        SpeedMode::Ultrafast => {
                            tr("极速，消耗更多额度", "Highest speed; increased usage")
                        }
                    };
                    format!(
                        "{}  {}",
                        paint(mode.name(), Color::Yellow),
                        dim(description)
                    )
                })
                .collect::<Vec<_>>();
            let current = options
                .iter()
                .position(|&mode| mode == self.speed)
                .unwrap_or(0);
            let title =
                mode_selector_title(tr("选择响应速度", "Response speed"), self.speed.name());
            let Some(i) = tui::select(&title, &labels, current)? else {
                return Ok(());
            };
            options[i]
        };
        validate_speed(&model, speed)?;
        let effort = self
            .effort
            .clone()
            .filter(|e| model.efforts.contains(e))
            .or_else(|| default_effort(&model));
        let summary = compatible_summary(&model, &previous.id, self.summary.clone());
        self.update_settings(model, effort, summary, speed)
    }

    fn set_tool_modes(&mut self, tools: ChatTools) -> AppResult<()> {
        if tools.both_required() {
            return Err(io::Error::other(tr(
                "一轮只能指定一个强制工具，请先将另一项改为 optional 或 disable。",
                "A turn can require only one tool. Set the other to optional or disable first.",
            ))
            .into());
        }
        if tools != self.tools
            && let Some(session) = self.session.as_mut()
        {
            session.set_tool_modes(tools)?;
        }
        self.tools = tools;
        Ok(())
    }

    fn command(&mut self, input: &str) -> AppResult<bool> {
        let kind = if self.model.is_some() {
            RequestKind::Responses(self.tools)
        } else {
            RequestKind::Image
        };
        if let Some(text) = input.strip_prefix("//") {
            self.send(Some(&format!("/{text}")), kind)?;
            return Ok(false);
        }
        if !input.starts_with('/') {
            self.send(Some(input), kind)?;
            return Ok(false);
        }
        let (command, argument) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        let argument = argument.trim();
        match command {
            "/quit" | "/exit" => return Ok(true),
            "/help" => {
                let help = if self.model.is_some() {
                    tr(HELP_ZH, HELP)
                } else {
                    tr(DRAW_HELP_ZH, DRAW_HELP)
                };
                println!("{help}");
            }
            "/models" => self.models()?,
            "/effort" => self.efforts()?,
            "/summary" => self.summaries(argument)?,
            "/speed" => self.set_speed(argument, None)?,
            "/fast" => self.set_speed(argument, Some(SpeedMode::Fast))?,
            "/ultrafast" => self.set_speed(argument, Some(SpeedMode::Ultrafast))?,
            "/usage" => self.print_usage(),
            "/resume" => {
                self.images.clear();
                self.schedule(Action::Resume)?;
            }
            "/delete" => {
                self.schedule(Action::Delete)?;
            }
            "/compact" => {
                self.chat_model()?;
                self.send(None, RequestKind::Responses(ChatTools::NONE))?;
            }
            "/search" => self.set_search_mode(argument)?,
            "/rename" => {
                let session = self.session.as_mut().ok_or_else(|| {
                    io::Error::other(tr(
                        "请先开始或恢复一个会话",
                        "Start or resume a session first.",
                    ))
                })?;
                if let Some(title) = argument_or_input(argument, tr("新标题：", "New title: "))?
                {
                    session.rename(tui::clean(&title).chars().take(120).collect())?;
                    println!(
                        "{} {}",
                        label(tr("会话已重命名为", "Session renamed to")),
                        one_line(&session.info.title)
                    );
                }
            }
            "/new" => {
                self.images.clear();
                self.schedule(Action::New)?;
            }
            "/image" => {
                if let Some(path) = argument_or_input(argument, tr("图片路径：", "Image path: "))?
                {
                    let image = compose::Attachment::new(std::fs::read(path)?)?;
                    self.images.add(image);
                    self.draft = compose::Draft::new(self.images.tags());
                }
            }
            "/draw" if argument.split_whitespace().next() == Some("--direct") => {
                return Err(io::Error::other(tr(
                    "请用 cachat --draw 启动直连生图，然后直接输入提示词。",
                    "Start direct image generation with cachat --draw, then enter a prompt.",
                ))
                .into());
            }
            "/draw" if argument.is_empty() || ToolMode::parse(argument).is_some() => {
                self.set_draw_mode(argument)?;
            }
            "/draw" => {
                self.chat_model()?;
                self.send(
                    Some(argument),
                    RequestKind::Responses(ChatTools::REQUIRE_DRAW),
                )?;
            }
            _ => eprintln!(
                "{} {}  {}",
                tr("未知命令", "Unknown command"),
                one_line(command),
                tr("输入 /help 查看命令。", "Enter /help.")
            ),
        }
        Ok(false)
    }

    fn print_usage(&mut self) {
        if self.model.is_some() {
            let last = self
                .session
                .as_ref()
                .and_then(|session| session.last_usage.as_ref());
            tui::print_usage(tr("上一轮 Token", "Last turn tokens"), last);
            tui::print_usage(
                tr("本次启动已报告 Token", "Reported tokens this run"),
                Some(&self.opened_usage),
            );
        }
        usage::print_account_quota(&self.cas, &mut self.account);
    }

    fn models(&mut self) -> AppResult<()> {
        let previous_model = self.chat_model()?;
        let catalog = self.client.models()?;
        let labels: Vec<_> = catalog.iter().map(model_label).collect();
        let current = catalog
            .iter()
            .position(|m| m.id == previous_model.id)
            .unwrap_or(0);
        if let Some(i) = tui::select(
            &label(tr("选择上游模型", "Upstream models")),
            &labels,
            current,
        )? {
            let model = catalog[i].clone();
            let effort = self
                .effort
                .clone()
                .filter(|e| model.efforts.contains(e))
                .or_else(|| default_effort(&model));
            let summary = compatible_summary(&model, &previous_model.id, self.summary.clone());
            let speed = compatible_speed(&model, self.speed);
            self.update_settings(model, effort, summary, speed)?;
        }
        Ok(())
    }

    fn efforts(&mut self) -> AppResult<()> {
        let previous_model = self.chat_model()?;
        let catalog = self.client.models()?;
        let model = select_model(&catalog, Some(&previous_model.id))?.clone();
        let labels: Vec<_> = model
            .efforts
            .iter()
            .map(|level| paint(one_line(level), Color::Yellow))
            .collect();
        let current = self
            .effort
            .as_ref()
            .and_then(|effort| model.efforts.iter().position(|v| v == effort))
            .unwrap_or(0);
        if let Some(i) = tui::select(
            &format!(
                "{}  {}",
                label(tr("选择推理档位", "Effort for")),
                paint(one_line(&model.id), Color::Blue)
            ),
            &labels,
            current,
        )? {
            let choice = model.efforts[i].clone();
            let summary = compatible_summary(&model, &previous_model.id, self.summary.clone());
            let speed = compatible_speed(&model, self.speed);
            self.update_settings(model, Some(choice), summary, speed)?;
        }
        Ok(())
    }

    fn summaries(&mut self, argument: &str) -> AppResult<()> {
        let previous_model = self.chat_model()?;
        if argument == "default" {
            return self.update_settings(
                previous_model.clone(),
                self.effort.clone(),
                None,
                self.speed,
            );
        }
        let catalog = self.client.models()?;
        let mut model = select_model(&catalog, Some(&previous_model.id))?.clone();
        let options = self.client.summary_options(&model)?;
        let summary = if argument.is_empty() {
            let mut labels = vec![format!(
                "{}  {}",
                paint("default", Color::Yellow),
                dim(tr("上游默认", "Upstream default"))
            )];
            labels.extend(
                options
                    .iter()
                    .map(|mode| paint(one_line(mode), Color::Yellow)),
            );
            let current = self
                .summary
                .as_ref()
                .and_then(|s| options.iter().position(|v| v == s))
                .map_or(0, |i| i + 1);
            let title = mode_selector_title(
                tr("选择思考总结档位", "Reasoning summary mode"),
                self.summary.as_deref().unwrap_or("default"),
            );
            let Some(i) = tui::select(&title, &labels, current)? else {
                return Ok(());
            };
            i.checked_sub(1).map(|i| options[i].clone())
        } else {
            if options.is_empty() {
                return Err(io::Error::other(tr(
                    "上游未提供此模型的思考总结档位。",
                    "Upstream provided no summary modes for this model.",
                ))
                .into());
            }
            if !options.iter().any(|mode| mode == argument) {
                return Err(io::Error::other(format!(
                    "{} {}",
                    tr("可选档位", "Available summary modes"),
                    options.join(", ")
                ))
                .into());
            }
            Some(argument.into())
        };
        model.summary_options = options;
        let effort = self
            .effort
            .clone()
            .filter(|e| model.efforts.contains(e))
            .or_else(|| default_effort(&model));
        let speed = compatible_speed(&model, self.speed);
        self.update_settings(model, effort, summary, speed)
    }

    fn update_settings(
        &mut self,
        model: ChatModel,
        effort: Option<String>,
        summary: Option<String>,
        speed: SpeedMode,
    ) -> AppResult<()> {
        ModelPreferences::save(
            &self.preferences_path,
            &model.id,
            effort.as_deref(),
            summary.as_deref(),
            speed,
        )?;
        if let Some(session) = self.session.as_mut() {
            session.settings(&model, effort.as_deref(), summary.as_deref(), speed)?;
        }
        self.model = Some(model);
        self.effort = effort;
        self.summary = summary;
        self.speed = speed;
        self.describe();
        Ok(())
    }

    fn delete(&mut self) -> AppResult<()> {
        let sessions = self.store.list()?;
        let labels: Vec<_> = sessions
            .iter()
            .map(|s| {
                [
                    paint(one_line(&s.title), Color::White),
                    field(
                        tr("模型", "model"),
                        &one_line(
                            s.model
                                .as_deref()
                                .unwrap_or(tr("上游默认", "upstream default")),
                        ),
                        Color::Blue,
                    ),
                    dim(one_line(&s.updated_at)),
                ]
                .join(&separator())
            })
            .collect();
        let current = self
            .session
            .as_ref()
            .and_then(|s| sessions.iter().position(|item| item.id == s.info.id))
            .unwrap_or(0);
        let Some(i) = tui::select(&label(tr("删除会话", "Delete a session")), &labels, current)?
        else {
            return Ok(());
        };
        let info = &sessions[i];
        let id = info.id;
        let title = one_line(&info.title);
        let deleting_current = self.session.as_ref().is_some_and(|s| s.info.id == id);
        if deleting_current {
            // Closing the current session releases its log lock before removal.
            self.session = None;
            self.images.clear();
        }
        self.store.delete(id)?;
        println!("{} {}", label(tr("已删除会话", "Deleted session")), title);
        Ok(())
    }

    fn resume(&mut self) -> AppResult<()> {
        let sessions = self.store.list()?;
        let labels: Vec<_> = sessions
            .iter()
            .map(|s| {
                [
                    paint(one_line(&s.title), Color::White),
                    field(
                        tr("模型", "model"),
                        &one_line(
                            s.model
                                .as_deref()
                                .unwrap_or(tr("上游默认", "upstream default")),
                        ),
                        Color::Blue,
                    ),
                    dim(one_line(&s.updated_at)),
                ]
                .join(&separator())
            })
            .collect();
        let current = self
            .session
            .as_ref()
            .and_then(|s| sessions.iter().position(|item| item.id == s.info.id))
            .unwrap_or(0);
        let Some(i) = tui::select(&label(tr("恢复会话", "Resume a session")), &labels, current)?
        else {
            return Ok(());
        };
        let info = &sessions[i];
        if self.session.as_ref().is_some_and(|s| s.info.id == info.id) {
            println!(
                "{} {}",
                dim(tr("当前会话", "Current session")),
                one_line(&info.title)
            );
            return Ok(());
        }
        let mut session = self.store.open(info.id)?;
        if self.model.is_some() {
            let catalog = self.client.models()?;
            let saved_model = session.info.model.as_deref();
            let model = if let Some(model) =
                saved_model.and_then(|id| select_model(&catalog, Some(id)).ok())
            {
                model
            } else {
                let labels = catalog.iter().map(model_label).collect::<Vec<_>>();
                let title = if saved_model.is_some() {
                    tr(
                        "原模型已不可用，请重新选择",
                        "Saved model unavailable. Choose a current model.",
                    )
                } else {
                    tr("为会话选择聊天模型", "Choose a chat model for this session")
                };
                let Some(i) = tui::select(&label(title), &labels, 0)? else {
                    return Ok(());
                };
                &catalog[i]
            }
            .clone();
            let effort = session
                .info
                .effort
                .clone()
                .filter(|e| model.efforts.contains(e))
                .or_else(|| default_effort(&model));
            let summary = compatible_summary(
                &model,
                saved_model.unwrap_or(""),
                session.info.summary.clone(),
            );
            let speed = compatible_speed(&model, session.info.service_tier);
            session.settings(&model, effort.as_deref(), summary.as_deref(), speed)?;
            self.tools = session.info.tools;
            self.model = Some(model);
            self.effort = effort;
            self.summary = summary;
            self.speed = speed;
        }
        println!(
            "{} {}",
            label(tr("已恢复会话", "Resumed")),
            one_line(&session.info.title)
        );
        for (role, text) in &session.recent {
            let name = match role.as_str() {
                "user" => paint(tr("你 › ", "you> "), Color::Green),
                "assistant" => label(tr("助手 › ", "assistant> ")),
                "summary" => tui::summary_heading(),
                "interrupted_user" => label(tr("中断的提问 › ", "interrupted prompt> ")),
                "partial_reply" => label(tr("部分回复 › ", "partial reply> ")),
                "stream_error" => paint(tr("错误 › ", "error> "), Color::Yellow),
                _ => label(tr("图片 › ", "image> ")),
            };
            if tui::interactive()
                && matches!(
                    role.as_str(),
                    "user" | "assistant" | "summary" | "partial_reply" | "interrupted_user"
                )
                && !compose::has_image_tags(text)
            {
                println!(
                    "{}",
                    markdown::with_heading(&name, text, markdown::terminal_width())
                );
            } else {
                println!("{name}{}", tui::clean(text));
            }
        }
        self.session = Some(session);
        self.describe();
        Ok(())
    }

    fn send(&mut self, prompt: Option<&str>, kind: RequestKind) -> AppResult<()> {
        let (message, images) = if let Some(prompt) = prompt {
            let (message, used) = compose::message(prompt, &self.images)?;
            if matches!(kind, RequestKind::Image)
                && !message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|part| {
                        part["text"]
                            .as_str()
                            .is_some_and(|text| !text.trim().is_empty())
                    })
            {
                self.draft = compose::Draft::new(prompt.to_owned());
                return Err(io::Error::other(tr(
                    "请补充提示词，说明想怎样编辑参考图。",
                    "Add a prompt describing how to edit the reference image.",
                ))
                .into());
            }
            let images = used
                .into_iter()
                .filter_map(|index| self.images.take(index))
                .collect();
            self.images.clear();
            (Some(message), images)
        } else {
            (None, Vec::new())
        };
        let title = tui::clean(prompt.unwrap_or(tr("会话", "Conversation")))
            .chars()
            .take(64)
            .collect();
        self.schedule(Action::Request(PendingRequest {
            title,
            message,
            images,
            kind,
        }))
    }

    fn schedule(&mut self, action: Action) -> AppResult<()> {
        if self.running.is_some() {
            self.queue.push_back(action);
            println!(
                "{}",
                dim(tr(
                    "已排队，本轮结束后执行。",
                    "Queued for after this turn."
                ))
            );
            return Ok(());
        }
        self.execute_action(action)
    }

    fn execute_action(&mut self, action: Action) -> AppResult<()> {
        match action {
            Action::Request(request) => self.start_request(request),
            Action::Resume => self.resume(),
            Action::Delete => self.delete(),
            Action::New => {
                self.session = None;
                println!("{}", label(tr("已开始新会话", "New conversation")));
                Ok(())
            }
        }
    }

    fn start_request(&mut self, request: PendingRequest) -> AppResult<()> {
        let compact = request.message.is_none();
        let standalone_image = matches!(request.kind, RequestKind::Image);
        if compact && self.session.as_ref().is_none_or(|s| s.context.is_empty()) {
            return Err(io::Error::other(tr(
                "当前没有可压缩的上下文",
                "There is no context to compact.",
            ))
            .into());
        }
        let model = if standalone_image {
            None
        } else {
            Some(self.chat_model()?.clone())
        };
        let speed = if let Some(model) = &model {
            validate_speed(model, self.speed)?;
            self.speed
        } else {
            SpeedMode::Standard
        };
        if self.session.is_none() {
            self.session = Some(self.store.create(
                request.title,
                model.as_ref(),
                self.effort.clone(),
                self.summary.clone(),
                speed,
                self.tools,
            )?);
        }
        let session = self.session.as_mut().expect("session was just opened");
        for image in request.images {
            session.save_attachment(image.bytes())?;
        }
        let summary = (!compact && !standalone_image)
            .then(|| self.summary.clone())
            .flatten();
        let turn = session.begin(
            request.message.clone(),
            model.as_ref(),
            self.effort.as_deref(),
            summary.as_deref(),
            speed,
        )?;
        let turn_id = turn.id;
        let mut input = if standalone_image {
            Vec::new()
        } else {
            session.context.clone()
        };
        input.push(
            request
                .message
                .unwrap_or_else(|| json!({"type":"compaction_trigger"})),
        );
        let session_id = session.info.id.to_string();
        if compact {
            println!("{}", dim(tr("正在压缩上下文…", "Compacting…")));
        } else if standalone_image {
            println!("{}", dim(tr("正在生成图片…", "Generating image…")));
        }
        io::stdout().flush()?;
        let client = self.client.clone();
        let effort = self.effort.clone();
        let kind = request.kind;
        let (send, incoming) = mpsc::sync_channel(64);
        let started = Instant::now();
        let worker = std::thread::Builder::new()
            .name("cachat-stream".into())
            .spawn(move || {
                let result = match kind {
                    RequestKind::Image => {
                        let message = &input[0];
                        let images: Vec<_> = message["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|part| part["image_url"].as_str())
                            .collect();
                        client.draw(turn_id, &session::message_text(message), &images)
                    }
                    RequestKind::Responses(tools) => client.stream(
                        ChatRequest {
                            session_id: &session_id,
                            model: model
                                .as_ref()
                                .expect("a Responses request has a chat model"),
                            effort: effort.as_deref(),
                            summary: summary.as_deref(),
                            speed,
                            input: &input,
                            tools,
                        },
                        |update| {
                            let event = match update {
                                ChatStreamEvent::Interrupted(failure) => {
                                    return send
                                        .send(StreamUpdate::Interrupted(failure.clone()))
                                        .map_err(|_| io::Error::from(io::ErrorKind::Interrupted));
                                }
                                ChatStreamEvent::Response(event) => event,
                            };
                            if matches!(
                                event["type"].as_str(),
                                Some(
                                    "response.output_text.delta"
                                        | "response.refusal.delta"
                                        | "response.reasoning_summary_text.delta"
                                        | "response.reasoning_summary_text.done"
                                        | "response.reasoning_summary_part.done"
                                        | "response.web_search_call.searching"
                                        | "response.image_generation_call.generating"
                                        | "response.image_generation_call.partial_image"
                                        | "response.output_item.done"
                                        | "response.output_text.annotation.added"
                                )
                            ) {
                                send.send(StreamUpdate::Event(event.clone(), Instant::now()))
                                    .map_err(|_| io::Error::from(io::ErrorKind::Interrupted))?;
                            }
                            Ok(())
                        },
                    ),
                };
                let _ = send.send(StreamUpdate::Done(result));
            });
        if let Err(error) = worker {
            session.abort(turn, None, Some(&error.to_string()))?;
            return Err(error.into());
        }
        self.running = Some(RunningTurn {
            turn,
            compact,
            incoming,
            renderer: tui::StreamRenderer::new(started),
            last_partial_reply: String::new(),
        });
        Ok(())
    }

    fn refresh(&mut self) -> compose::Refresh {
        let mut output = String::new();
        for _ in 0..64 {
            let Some(running) = self.running.as_ref() else {
                break;
            };
            let update = match running.incoming.try_recv() {
                Ok(update) => update,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => disconnected(),
            };
            let (text, diagnostics) = self.consume(update);
            output.push_str(&text);
            output.push_str(&diagnostics);
        }
        let preview = self.running.as_mut().and_then(|running| {
            let preview = running.renderer.refresh_markdown();
            output.push_str(&running.renderer.take_output());
            preview
        });
        compose::Refresh {
            output,
            preview,
            working: self.running.is_some(),
            queue_ready: self.running.is_none() && !self.queue.is_empty(),
        }
    }

    fn wait_for_turn(&mut self) -> io::Result<()> {
        while let Some(running) = self.running.as_ref() {
            let update = running.incoming.recv().unwrap_or_else(|_| disconnected());
            let (text, diagnostics) = self.consume(update);
            print!("{text}");
            io::stdout().flush()?;
            eprint!("{diagnostics}");
        }
        Ok(())
    }

    fn consume(&mut self, update: StreamUpdate) -> (String, String) {
        let Some(session) = self.session.as_mut() else {
            return (String::new(), String::new());
        };
        match update {
            StreamUpdate::Event(event, received_at) => {
                let renderer = &mut self
                    .running
                    .as_mut()
                    .expect("event for an active turn")
                    .renderer;
                renderer.event(session, &event, received_at);
                (renderer.take_output(), String::new())
            }
            StreamUpdate::Interrupted(failure) => {
                let running = self
                    .running
                    .as_mut()
                    .expect("interruption for an active turn");
                let partial = running.renderer.interrupt_attempt();
                let mut diagnostics = String::new();
                if let Err(error) = session.record_stream_failure(&running.turn, &failure, &partial)
                {
                    diagnostics.push_str(&format!("cachat: {}\n", tui::clean(&error.to_string())));
                }
                if !partial.text.is_empty() {
                    running.last_partial_reply = partial.text;
                }
                let mut output = running.renderer.take_output();
                if failure.recovery != Recovery::Stop {
                    let action = match failure.recovery {
                        Recovery::Retry => tr("流中断，正在重试", "Stream interrupted, retrying"),
                        Recovery::Fallback => tr("切换到 HTTPS SSE", "Falling back to HTTPS SSE"),
                        Recovery::Stop => unreachable!(),
                    };
                    output.push_str(&format!(
                        "{}  {}\n",
                        paint(action, Color::Yellow),
                        dim(tui::clean(&failure.message))
                    ));
                }
                (output, diagnostics)
            }
            StreamUpdate::Done(result) => {
                let running = self
                    .running
                    .take()
                    .expect("terminal event for an active turn");
                let mut result = match result {
                    Ok(result) => result,
                    Err(error) => {
                        let mut diagnostics =
                            format!("cachat: {}\n", tui::clean(&error.to_string()));
                        if let Err(error) = session.abort(
                            running.turn,
                            Some(&running.last_partial_reply),
                            Some(&error.to_string()),
                        ) {
                            diagnostics
                                .push_str(&format!("cachat: {}\n", tui::clean(&error.to_string())));
                        }
                        return ("\n".into(), diagnostics);
                    }
                };
                if running.compact
                    && !matches!(result.status, ChatStatus::Failed(_))
                    && !result.output.iter().any(is_compaction)
                {
                    result.status = ChatStatus::Failed(
                        tr(
                            "上游没有返回可用的压缩结果",
                            "Upstream returned no usable compaction item.",
                        )
                        .into(),
                    );
                }
                let status = result.status.clone();
                let first_text_ms = running.renderer.first_text_ms();
                let partial = if running.renderer.partial_text().is_empty() {
                    running.last_partial_reply
                } else {
                    running.renderer.partial_text().to_owned()
                };
                let mut output = running.renderer.finish(session, &result);
                if let Some(speed) = running.turn.speed {
                    output.push_str(&speed_report(speed, result.service_tier.as_deref()));
                }
                let mut diagnostics = String::new();
                if let Some(raw) = result.usage.as_ref() {
                    self.opened_usage
                        .accumulate(&Usage::from_response(Some(raw), result.tool_usage.as_ref()));
                }
                if let Err(error) =
                    session.finish(running.turn, result, first_text_ms, Some(&partial))
                {
                    diagnostics.push_str(&format!("cachat: {}\n", tui::clean(&error.to_string())));
                }
                match status {
                    ChatStatus::Completed if running.compact => output.push_str(&format!(
                        "{}\n",
                        label(tr("上下文已压缩", "Context compacted."))
                    )),
                    ChatStatus::Completed => {}
                    ChatStatus::Incomplete(reason) => diagnostics.push_str(&format!(
                        "{} {}\n",
                        tr("响应未完成：", "Incomplete response:"),
                        tui::clean(&reason)
                    )),
                    ChatStatus::Failed(reason) => {
                        output.push_str(&format!("cachat: {}\n", tui::clean(&reason)))
                    }
                }
                (output, diagnostics)
            }
        }
    }

    fn abort_running(&mut self) -> io::Result<()> {
        if let Some(running) = self.running.take()
            && let Some(session) = self.session.as_mut()
        {
            let partial = if running.renderer.partial_text().is_empty() {
                &running.last_partial_reply
            } else {
                running.renderer.partial_text()
            };
            session.abort(running.turn, Some(partial), None)?;
        }
        Ok(())
    }
}

fn disconnected() -> StreamUpdate {
    StreamUpdate::Done(Err(cas_core::CasError::Remote(
        tr("流式连接已中断", "Stream worker stopped unexpectedly").into(),
    )))
}

fn mode_selector_title(title: &str, current: &str) -> String {
    format!(
        "{}{}{}",
        label(title),
        separator(),
        field(tr("当前", "current"), &one_line(current), Color::Yellow)
    )
}

fn select_tool_mode(
    command: &str,
    argument: &str,
    title: &str,
    current: ToolMode,
    descriptions: [&str; 3],
) -> AppResult<Option<ToolMode>> {
    if !argument.is_empty() {
        let mode = ToolMode::parse(argument).ok_or_else(|| {
            io::Error::other(format!(
                "{} {command} must | optional | disable",
                tr("用法", "Usage"),
            ))
        })?;
        return Ok(Some(mode));
    }
    let title = mode_selector_title(title, current.name());
    let labels: Vec<_> = ToolMode::ALL
        .into_iter()
        .zip(descriptions)
        .map(|(mode, description)| {
            format!(
                "{}  {}",
                paint(mode.name(), Color::Yellow),
                dim(description)
            )
        })
        .collect();
    let selected = ToolMode::ALL
        .iter()
        .position(|&mode| mode == current)
        .unwrap_or(0);
    Ok(tui::select(&title, &labels, selected)?.map(|index| ToolMode::ALL[index]))
}

fn argument_or_input(argument: &str, label: &str) -> io::Result<Option<String>> {
    let value = if argument.is_empty() {
        tui::input(label)?
    } else {
        Some(argument.to_string())
    };
    Ok(value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty()))
}

fn model_label(model: &ChatModel) -> String {
    [
        paint(one_line(&model.name), Color::White),
        dim(one_line(&model.id)),
        field(tr("上下文上限", "context"), &window(model), Color::Magenta),
        field(
            tr("速度", "speeds"),
            &speed_options(model)
                .iter()
                .map(|mode| mode.name())
                .collect::<Vec<_>>()
                .join("/"),
            Color::Yellow,
        ),
    ]
    .join(&separator())
}

fn speed_report(requested: SpeedMode, reported: Option<&str>) -> String {
    let actual = reported.unwrap_or(tr("未知（上游未返回）", "unknown (not reported)"));
    let matches = reported.and_then(|tier| tier.parse::<SpeedMode>().ok()) == Some(requested);
    let color = if matches { Color::Green } else { Color::Yellow };
    format!(
        "{}{}{}\n",
        field(
            tr("请求速度", "requested speed"),
            requested.name(),
            Color::Yellow
        ),
        separator(),
        field(
            tr("上游返回档位", "reported service tier"),
            &one_line(actual),
            color
        )
    )
}

fn window(model: &ChatModel) -> String {
    model.context_window.map_or_else(
        || tr("由上游限制", "unlimited locally").into(),
        |n| n.to_string(),
    )
}
