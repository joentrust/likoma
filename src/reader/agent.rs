use super::{Reader, actions::*, chrome::Input};
use crate::agent::{
    catalog::{self, Availability, Detected},
    conversation::{self, COMPARE_REQUEST, Conversation, SUMMARY_REQUEST},
    session::{Event, Launch, Prompt, Session},
};
use crate::ui::field::{FieldKey, TextField};
use gpui::{AppContext, ClipboardItem, Context, Keystroke, Window};
use std::ffi::OsString;

use std::path::PathBuf;

const EXPLAIN_REQUEST: &str = "Explain the selected text.";
const MAX_EXPLAINED_CHARS: usize = 4_000;

pub(super) enum Ask {
    Summary,
    Compare,
    Question(String),
    Explain(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Connection {
    Idle,
    Detecting,
    Starting,
    Ready,
    Working,
    Failed(String),
}

pub(super) struct AgentPanel {
    pub open: bool,
    pub agents: Option<Vec<Detected>>,
    pub selected: Option<usize>,
    pub choosing: bool,
    pub name: String,
    pub connection: Connection,
    pub conversation: Conversation,
    pub composer: TextField,
    pub bridge: Option<crate::bridge::Listener>,
    pub calls: Vec<crate::bridge::Call>,
    pub waiting: std::collections::BTreeMap<u64, crate::bridge::Call>,
    pub allow_highlights: bool,
    pub allow_notes: bool,
    pub granted: Option<std::time::Instant>,
    pub next_approval: u64,
    pub feed_scroll: gpui::ScrollHandle,
    pub follow: bool,
    pub scope: Option<std::collections::BTreeSet<u64>>,
    pub back: Option<(u64, usize)>,
    path: OsString,
    session: Option<Session>,
    epoch: u64,
}

impl Default for AgentPanel {
    fn default() -> Self {
        Self {
            open: false,
            agents: None,
            selected: None,
            choosing: false,
            name: "Agent".into(),
            connection: Connection::Idle,
            conversation: Conversation::default(),
            composer: TextField::default(),
            bridge: None,
            calls: Vec::new(),
            waiting: std::collections::BTreeMap::new(),
            allow_highlights: false,
            allow_notes: false,
            granted: None,
            next_approval: 0,
            feed_scroll: gpui::ScrollHandle::new(),
            follow: true,
            scope: None,
            back: None,
            path: OsString::new(),
            session: None,
            epoch: 0,
        }
    }
}

impl AgentPanel {
    pub fn ready(&self) -> bool {
        self.connection == Connection::Ready
    }
}

impl Reader {
    pub(super) fn toggle_agent(
        &mut self,
        _: &ToggleAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agent.open = !self.agent.open;
        if self.agent.open {
            self.chrome.inspector = None;
            self.chrome.input = Input::Agent;
            self.detect_agents(cx);
        } else if self.chrome.input == Input::Agent {
            self.chrome.input = Input::None;
        }
        self.focus.focus(window);
        self.request(window);
        cx.notify();
    }

    fn detect_agents(&mut self, cx: &mut Context<Self>) {
        if self.agent.agents.is_some() || self.agent.connection == Connection::Detecting {
            return;
        }
        self.agent.connection = Connection::Detecting;
        let scan = cx.background_spawn(async {
            let path = catalog::search_path();
            let agents = catalog::detect(&path);
            (path, agents)
        });
        cx.spawn(async move |this, cx| {
            let (path, agents) = scan.await;
            let _ = this.update(cx, |this, cx| {
                let first = agents
                    .iter()
                    .position(|agent| matches!(agent.availability, Availability::Ready(_)));
                this.agent.path = path;
                this.agent.agents = Some(agents);
                this.agent.connection = Connection::Idle;
                if let Some(index) = first {
                    this.start_agent(index, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_agent(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(detected) = self
            .agent
            .agents
            .as_ref()
            .and_then(|agents| agents.get(index))
        else {
            return;
        };
        let Some(args) = detected.launch_args() else {
            return;
        };
        let name = detected.spec.name.to_string();
        self.agent.session = None;
        self.agent.epoch += 1;
        self.agent.selected = Some(index);
        self.agent.choosing = false;
        self.agent.name = name;
        let mcp = match std::env::current_exe() {
            Ok(path) => path,
            Err(error) => {
                self.agent.connection =
                    Connection::Failed(format!("The reader could not locate itself. {error}"));
                return;
            }
        };
        let cwd = self
            .tabs
            .current()
            .and_then(|tab| tab.path.parent().map(PathBuf::from))
            .unwrap_or_else(std::env::temp_dir);
        let attach = self.ensure_bridge(cx);
        let launch = Launch {
            args,
            path: self.agent.path.clone(),
            cwd,
            mcp,
            attach,
        };
        match Session::start(launch) {
            Ok((session, events)) => {
                self.agent.session = Some(session);
                self.agent.connection = Connection::Starting;
                let epoch = self.agent.epoch;
                cx.spawn(async move |this, cx| {
                    while let Ok(event) = events.recv().await {
                        if this
                            .update(cx, |this, cx| this.receive_agent(epoch, event, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => {
                self.agent.connection = Connection::Failed(format!("{error:#}"));
            }
        }
        cx.notify();
    }

    fn receive_agent(&mut self, epoch: u64, event: Event, cx: &mut Context<Self>) {
        if epoch != self.agent.epoch {
            return;
        }
        match event {
            Event::Connected(name) => {
                self.agent.name = name;
                self.agent.connection = Connection::Ready;
                #[cfg(debug_assertions)]
                self.preview_after_agent_ready(cx);
            }
            Event::Update(update) => self.agent.conversation.apply(update),
            Event::Permission {
                request,
                title,
                choices,
            } => {
                let question = format!("Allow {} to use {title}?", self.agent.name);
                self.agent
                    .conversation
                    .permission(request, question, Vec::new(), choices)
            }
            Event::TurnEnded(stop) => {
                self.decline_waiting_calls();
                self.agent.conversation.finish_turn();
                match stop.as_str() {
                    "EndTurn" => {}
                    "Cancelled" => self.agent.conversation.notice("Stopped."),
                    other => self
                        .agent
                        .conversation
                        .notice(format!("The agent stopped early: {other}.")),
                }
                self.agent.connection = Connection::Ready;
            }
            Event::Failed(message) => {
                self.decline_waiting_calls();
                self.agent.session = None;
                self.agent.connection = Connection::Failed(message);
            }
        }
        cx.notify();
    }

    pub(super) fn explain_selection(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(text)) = self.selected_text() else {
            return;
        };
        let page = self.selection.as_ref().map_or(1, |selection| {
            selection.anchor.page.min(selection.head.page) + 1
        });
        let excerpt: String = text.chars().take(MAX_EXPLAINED_CHARS).collect();
        self.send_prompt(
            Ask::Explain(format!(
                "Explain this passage from page {page} in plain language:\n\n\"{excerpt}\""
            )),
            cx,
        );
    }

    pub(super) fn ask_agent(&mut self, question: Option<String>, cx: &mut Context<Self>) {
        self.send_prompt(question.map_or(Ask::Summary, Ask::Question), cx);
    }

    pub(super) fn compare_documents(&mut self, cx: &mut Context<Self>) {
        self.share_all(cx);
        self.send_prompt(Ask::Compare, cx);
    }

    fn send_prompt(&mut self, ask: Ask, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.current() else {
            return;
        };
        if self.agent.session.is_none() || !self.agent.ready() {
            return;
        }
        let title = tab.title();
        let (page, count, path) = (tab.page + 1, tab.count, tab.path.clone());
        let active = self.tabs.active;
        let shared = match ask {
            Ask::Summary | Ask::Explain(_) => vec![active],
            Ask::Compare | Ask::Question(_) => self.shared_tabs(),
        };
        let shared = if shared.is_empty() {
            vec![active]
        } else {
            shared
        };
        let sources = self.sources(&shared);
        let many = sources.len() > 1;
        let names = || {
            sources
                .iter()
                .map(|(source, _)| source.label.clone())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let (display, text, context) = match ask {
            Ask::Summary => (
                SUMMARY_REQUEST.to_string(),
                conversation::summary_prompt(&path),
                format!("{title}, {count} pages"),
            ),
            Ask::Compare => (
                COMPARE_REQUEST.to_string(),
                conversation::compare_prompt(&sources),
                names(),
            ),
            Ask::Question(question) if many => (
                question.clone(),
                conversation::sources_prompt(&question, &sources),
                names(),
            ),
            Ask::Question(question) => (
                question.clone(),
                conversation::question_prompt(&question, &path, page),
                format!("{title}, page {page}"),
            ),
            Ask::Explain(question) => (
                EXPLAIN_REQUEST.to_string(),
                conversation::question_prompt(&question, &path, page),
                format!("{title}, page {page}"),
            ),
        };
        let prompt = Prompt {
            text,
            file: (!many).then(|| (title, conversation::file_uri(&path))),
        };
        let Some(session) = self.agent.session.as_ref() else {
            return;
        };
        if session.prompt(prompt) {
            let sources = sources.into_iter().map(|(source, _)| source).collect();
            self.agent.conversation.ask(&display, &context, sources);
            self.agent.follow = true;
            self.agent.connection = Connection::Working;
        }
        cx.notify();
    }

    pub(super) fn stop_agent(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.agent.session {
            session.cancel();
        }
        cx.notify();
    }

    pub(super) fn answer_permission(
        &mut self,
        request: u64,
        choice: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let label = choice
            .as_ref()
            .map_or_else(|| "Rejected".to_string(), |(_, name)| name.clone());
        if self.agent.waiting.contains_key(&request) {
            self.settle_highlight(request, choice.map(|(id, _)| id), cx);
            self.agent.conversation.choose(request, label);
            cx.notify();
            return;
        }
        let Some(session) = &self.agent.session else {
            return;
        };
        if let Some((id, _)) = &choice
            && let Some((title, kind)) = self.agent.conversation.choice(request, id)
            && title.contains("Highlight")
        {
            match kind {
                conversation::ChoiceKind::AllowAlways => self.agent.allow_highlights = true,
                conversation::ChoiceKind::AllowOnce => {
                    self.agent.granted = Some(std::time::Instant::now())
                }
                _ => {}
            }
        }
        session.answer(request, choice.map(|(id, _)| id));
        self.agent.conversation.choose(request, label);
        cx.notify();
    }

    pub(super) fn copy_answer(&mut self, cx: &mut Context<Self>) {
        if let Some(answer) = self.agent.conversation.last_answer() {
            cx.write_to_clipboard(ClipboardItem::new_string(answer.to_string()));
        }
    }

    pub(super) fn agent_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        match self.agent.composer.handle(keystroke) {
            FieldKey::Ignored => return false,
            FieldKey::Submit => {
                let question = self.agent.composer.text.trim().to_string();
                if !question.is_empty() && self.agent.ready() && self.tabs.current().is_some() {
                    self.agent.composer.clear();
                    self.ask_agent(Some(question), cx);
                }
            }
            FieldKey::Cancel => self.chrome.input = Input::None,
            _ => {}
        }
        cx.notify();
        true
    }
}
