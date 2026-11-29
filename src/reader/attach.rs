use super::{Reader, markup::MAX_UNSAVED_MARKUPS};
use crate::agent::conversation::{Choice, ChoiceKind};
use crate::bridge::{Call, Reply, Request, SelectionInfo, TabInfo};
use crate::pdf::{
    markup::{Edit, Markup, MarkupKind, PageMarks},
    text::TextRect,
};
use crate::ui::theme::Marker;
use gpui::{Context, Window};
use std::path::PathBuf;

const APPROVAL_BASE: u64 = 1 << 40;
const GRANT_WINDOW: std::time::Duration = std::time::Duration::from_secs(120);
const MAX_QUOTED_CHARS: usize = 120;
const ALLOW_ONCE: &str = "once";
const ALLOW_ALWAYS: &str = "always";
const REJECT: &str = "reject";

fn refuse(message: impl Into<String>) -> Reply {
    Reply::Error {
        message: message.into(),
    }
}

impl Reader {
    pub(super) fn ensure_bridge(&mut self, cx: &mut Context<Self>) -> Option<(String, String)> {
        if let Some(listener) = &self.agent.bridge {
            return Some((listener.endpoint.clone(), listener.token.clone()));
        }
        let (listener, calls) = match crate::bridge::listen() {
            Ok(started) => started,
            Err(error) => {
                eprintln!("Likoma could not open the agent bridge. {error:#}");
                return None;
            }
        };
        let attach = (listener.endpoint.clone(), listener.token.clone());
        self.agent.bridge = Some(listener);
        cx.spawn(async move |this, cx| {
            while let Ok(call) = calls.recv().await {
                let queued = this.update(cx, |this, cx| {
                    this.agent.calls.push(call);
                    cx.notify();
                });
                if queued.is_err() {
                    break;
                }
            }
        })
        .detach();
        Some(attach)
    }

    pub(super) fn serve_agent_calls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for call in std::mem::take(&mut self.agent.calls) {
            if matches!(call.request, Request::Highlight { .. }) {
                self.receive_highlight(call, cx);
            } else {
                let reply = self.answer_call(&call.request, window, cx);
                call.answer(reply);
            }
        }
    }

    fn highlight_allowed(&mut self) -> bool {
        if self.agent.allow_highlights {
            return true;
        }
        self.agent
            .granted
            .take()
            .is_some_and(|granted| granted.elapsed() < GRANT_WINDOW)
    }

    pub(super) fn receive_highlight(&mut self, call: Call, cx: &mut Context<Self>) {
        let Request::Highlight {
            page, quote, path, ..
        } = &call.request
        else {
            return;
        };
        let checked = self
            .tab_for(Some(path))
            .and_then(|index| self.check_highlight(index, *page).map(|()| index));
        let index = match checked {
            Ok(index) => index,
            Err(reply) => return call.answer(reply),
        };
        if self.highlight_allowed() {
            let reply = self.apply_highlight(&call.request, cx);
            return call.answer(reply);
        }
        let title = format!(
            "Allow {} to highlight \u{201c}{}\u{201d} on page {page} of {}? You can undo it with {} Z.",
            self.agent.name,
            quote.chars().take(MAX_QUOTED_CHARS).collect::<String>(),
            self.tabs.entries[index].title(),
            super::commands::modifier(),
        );
        self.agent.next_approval += 1;
        let request = APPROVAL_BASE + self.agent.next_approval;
        let choice = |id: &str, name: &str, kind| Choice {
            id: id.into(),
            name: name.into(),
            kind,
        };
        self.agent.conversation.permission(
            request,
            title,
            vec![
                choice(ALLOW_ONCE, "Allow once", ChoiceKind::AllowOnce),
                choice(
                    ALLOW_ALWAYS,
                    "Always allow highlights",
                    ChoiceKind::AllowAlways,
                ),
                choice(REJECT, "Reject", ChoiceKind::RejectOnce),
            ],
        );
        self.agent.waiting.insert(request, call);
        cx.notify();
    }

    pub(super) fn settle_highlight(
        &mut self,
        request: u64,
        choice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self.agent.waiting.remove(&request) else {
            return;
        };
        let reply = match choice.as_deref() {
            Some(ALLOW_ALWAYS) => {
                self.agent.allow_highlights = true;
                self.apply_highlight(&call.request, cx)
            }
            Some(ALLOW_ONCE) => self.apply_highlight(&call.request, cx),
            _ => refuse("The user declined this highlight."),
        };
        call.answer(reply);
    }

    pub(super) fn decline_waiting_calls(&mut self) {
        for (request, call) in std::mem::take(&mut self.agent.waiting) {
            self.agent
                .conversation
                .choose(request, "No longer needed".into());
            call.answer(refuse(
                "The request was withdrawn before the user answered.",
            ));
        }
    }

    fn check_highlight(&self, index: usize, page: usize) -> Result<(), Reply> {
        let tab = &self.tabs.entries[index];
        if tab.lock.is_some() {
            return Err(refuse(
                "This PDF is still locked. Ask the user to unlock it first.",
            ));
        }
        if tab.saving {
            return Err(refuse("The PDF is being saved. Try again in a moment."));
        }
        if tab.unsaved().len() >= MAX_UNSAVED_MARKUPS {
            return Err(refuse(
                "The document has too many unsaved changes. Ask the user to save first.",
            ));
        }
        if page == 0 || page > tab.count {
            return Err(refuse(format!(
                "Page {page} is not in this PDF, which has {} pages.",
                tab.count
            )));
        }
        Ok(())
    }

    fn apply_highlight(&mut self, request: &Request, cx: &mut Context<Self>) -> Reply {
        let Request::Highlight {
            path,
            page,
            quote,
            rects,
        } = request
        else {
            return refuse("Not a highlight request.");
        };
        let index = match self.tab_for(Some(path)) {
            Ok(index) => index,
            Err(reply) => return reply,
        };
        if let Err(reply) = self.check_highlight(index, *page) {
            return reply;
        }
        let rects: Vec<TextRect> = rects
            .iter()
            .filter(|rect| {
                rect.iter()
                    .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
                    && rect[0] < rect[2]
                    && rect[1] < rect[3]
            })
            .map(|rect| TextRect {
                left: rect[0],
                top: rect[1],
                right: rect[2],
                bottom: rect[3],
            })
            .collect();
        if rects.is_empty() {
            return refuse("The passage has no position on the page.");
        }
        let tab = &mut self.tabs.entries[index];
        tab.edits.push(Edit::Markup(Markup {
            kind: MarkupKind::Highlight,
            color: Marker::ALL[0],
            quote: quote.clone(),
            pages: vec![PageMarks {
                page: page - 1,
                rects,
            }],
        }));
        tab.undone.clear();
        let title = tab.title();
        self.schedule_autosave(cx);
        cx.notify();
        Reply::Done {
            message: format!(
                "Highlighted on page {page} of {title}. It is an unsaved change the user can undo or save."
            ),
        }
    }

    fn tab_for(&self, path: Option<&str>) -> Result<usize, Reply> {
        match path {
            Some(path) => {
                let path = PathBuf::from(path);
                let path = path.canonicalize().unwrap_or(path);
                self.tabs
                    .entries
                    .iter()
                    .position(|tab| tab.path == path)
                    .ok_or_else(|| refuse(format!("{} is not open in Likoma.", path.display())))
            }
            None if self.tabs.entries.is_empty() => Err(refuse("No document is open in Likoma.")),
            None => Ok(self.tabs.active),
        }
    }

    pub(super) fn answer_call(
        &mut self,
        request: &Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Reply {
        match request {
            Request::Tab { path } => match self.tab_for(path.as_deref()) {
                Ok(index) => {
                    let tab = &self.tabs.entries[index];
                    Reply::Tab(TabInfo {
                        path: tab.path.to_string_lossy().into_owned(),
                        title: tab.title(),
                        page: tab.page + 1,
                        page_count: tab.count,
                        locked: tab.lock.is_some(),
                    })
                }
                Err(reply) => reply,
            },
            Request::Selection => {
                let Some(tab) = self.tabs.current() else {
                    return refuse("No document is open in Likoma.");
                };
                let path = Some(tab.path.to_string_lossy().into_owned());
                let page = self
                    .selection
                    .as_ref()
                    .filter(|selection| !selection.is_empty())
                    .map(|selection| selection.anchor.page.min(selection.head.page) + 1);
                match self.selected_text() {
                    None => Reply::Selection(SelectionInfo {
                        path,
                        page: None,
                        text: None,
                    }),
                    Some(Ok(text)) => Reply::Selection(SelectionInfo {
                        path,
                        page,
                        text: Some(text),
                    }),
                    Some(Err(_)) => refuse(
                        "The selection cannot be read yet. Ask the user to select the text again.",
                    ),
                }
            }
            Request::GotoPage { path, page } => {
                let index = match self.tab_for(path.as_deref()) {
                    Ok(index) => index,
                    Err(reply) => return reply,
                };
                let count = self.tabs.entries[index].count;
                if *page == 0 || *page > count {
                    return refuse(format!(
                        "Page {page} is not in this PDF, which has {count} pages."
                    ));
                }
                if index != self.tabs.active {
                    self.activate_tab(index, window, cx);
                }
                self.jump(page - 1, None, window, cx);
                cx.notify();
                Reply::Done {
                    message: format!(
                        "Showing page {page} of {}.",
                        self.tabs.entries[index].title()
                    ),
                }
            }
            Request::Highlight { .. } => self.apply_highlight(request, cx),
        }
    }
}
