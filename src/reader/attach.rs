use super::{Reader, markup::MAX_UNSAVED_MARKUPS};
use crate::agent::conversation::{Choice, ChoiceKind};
use crate::bridge::{Call, Mark, NoteItem, OpenDocuments, Reply, Request, SelectionInfo, TabInfo};
use crate::pdf::{
    markup::{Edit, Markup, MarkupKind, Note, PageMarks},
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
            } else if matches!(call.request, Request::AddNote { .. }) {
                self.receive_notes(call, cx);
            } else if matches!(call.request, Request::FillForm { .. }) {
                self.receive_form_fill(call, cx);
            } else if matches!(call.request, Request::Redact { .. }) {
                self.receive_redaction(call, cx);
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

    fn check_marks(&self, marks: &[Mark]) -> Result<Vec<usize>, Reply> {
        if marks.is_empty() {
            return Err(refuse("There is nothing to highlight."));
        }
        marks
            .iter()
            .map(|mark| {
                let index = self.tab_for(Some(&mark.path))?;
                self.check_highlight(index, mark.page)?;
                Ok(index)
            })
            .collect()
    }

    pub(super) fn receive_highlight(&mut self, call: Call, cx: &mut Context<Self>) {
        let Request::Highlight { marks } = &call.request else {
            return;
        };
        let indices = match self.check_marks(marks) {
            Ok(indices) => indices,
            Err(reply) => return call.answer(reply),
        };
        if self.highlight_allowed() {
            let reply = self.apply_highlight(&call.request, cx);
            return call.answer(reply);
        }
        let quoted = |quote: &str| {
            let mut short: String = quote.chars().take(MAX_QUOTED_CHARS).collect();
            if short.len() < quote.len() {
                short.push_str("...");
            }
            short
        };
        let undo = format!("{} Z", super::commands::modifier());
        let mut documents = indices.clone();
        documents.sort_unstable();
        documents.dedup();
        let (title, items, allow) = if let [mark] = marks.as_slice() {
            (
                format!(
                    "Allow {} to highlight \u{201c}{}\u{201d} on page {} of {}? You can undo it with {undo}.",
                    self.agent.name,
                    quoted(&mark.quote),
                    mark.page,
                    self.tabs.entries[indices[0]].title(),
                ),
                Vec::new(),
                "Allow once".to_string(),
            )
        } else {
            let labels = self.tab_labels();
            let place = if let [only] = documents.as_slice() {
                self.tabs.entries[*only].title()
            } else {
                format!("{} documents", documents.len())
            };
            (
                format!(
                    "Allow {} to add {} highlights in {place}? Each document can undo its own with {undo}.",
                    self.agent.name,
                    marks.len(),
                ),
                marks
                    .iter()
                    .zip(&indices)
                    .map(|(mark, index)| {
                        (
                            labels[*index].clone(),
                            format!("p. {} \u{201c}{}\u{201d}", mark.page, quoted(&mark.quote)),
                        )
                    })
                    .collect(),
                format!("Allow all {}", marks.len()),
            )
        };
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
            items,
            vec![
                choice(ALLOW_ONCE, &allow, ChoiceKind::AllowOnce),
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

    fn check_notes(&self, notes: &[NoteItem]) -> Result<Vec<usize>, Reply> {
        if notes.is_empty() {
            return Err(refuse("There is nothing to save as a note."));
        }
        notes
            .iter()
            .map(|note| {
                let index = self.tab_for(Some(&note.path))?;
                self.check_highlight(index, note.page)?;
                Ok(index)
            })
            .collect()
    }

    pub(super) fn receive_notes(&mut self, call: Call, cx: &mut Context<Self>) {
        let Request::AddNote { notes } = &call.request else {
            return;
        };
        let indices = match self.check_notes(notes) {
            Ok(indices) => indices,
            Err(reply) => return call.answer(reply),
        };
        if self.agent.allow_notes {
            let reply = self.apply_notes(&call.request, cx);
            return call.answer(reply);
        }
        let short = |text: &str| {
            let mut trimmed: String = text.chars().take(MAX_QUOTED_CHARS).collect();
            if trimmed.len() < text.len() {
                trimmed.push_str("...");
            }
            trimmed
        };
        let undo = format!("{} Z", super::commands::modifier());
        let (title, items, allow) = if let [note] = notes.as_slice() {
            (
                format!(
                    "Allow {} to add a note on page {} of {}? You can undo it with {undo}.",
                    self.agent.name,
                    note.page,
                    self.tabs.entries[indices[0]].title(),
                ),
                vec![(format!("p. {}", note.page), short(&note.body))],
                "Allow once".to_string(),
            )
        } else {
            let labels = self.tab_labels();
            (
                format!(
                    "Allow {} to add {} notes? Each document can undo its own with {undo}.",
                    self.agent.name,
                    notes.len(),
                ),
                notes
                    .iter()
                    .zip(&indices)
                    .map(|(note, index)| {
                        (
                            labels[*index].clone(),
                            format!("p. {}: {}", note.page, short(&note.body)),
                        )
                    })
                    .collect(),
                format!("Allow all {}", notes.len()),
            )
        };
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
            items,
            vec![
                choice(ALLOW_ONCE, &allow, ChoiceKind::AllowOnce),
                choice(ALLOW_ALWAYS, "Always allow notes", ChoiceKind::AllowAlways),
                choice(REJECT, "Reject", ChoiceKind::RejectOnce),
            ],
        );
        self.agent.waiting.insert(request, call);
        cx.notify();
    }

    pub(super) fn receive_form_fill(&mut self, call: Call, cx: &mut Context<Self>) {
        let Request::FillForm { path, fields } = &call.request else {
            return;
        };
        let index = match self.tab_for(Some(path)) {
            Ok(index) => index,
            Err(reply) => return call.answer(reply),
        };
        if let Err(reply) = self.check_highlight(index, 1) {
            return call.answer(reply);
        }
        if fields.is_empty() {
            return call.answer(refuse("No form fields were provided."));
        }
        let items = fields
            .iter()
            .map(|field| {
                let display = match (&field.value, field.checked) {
                    (Some(value), _) => value.clone(),
                    (None, Some(true)) => "Checked".into(),
                    (None, Some(false)) => "Unchecked".into(),
                    (None, None) => "(unchanged)".into(),
                };
                (field.name.clone(), display)
            })
            .collect();
        let title = format!(
            "Allow {} to fill {} form field{} in {}?",
            self.agent.name,
            fields.len(),
            if fields.len() == 1 { "" } else { "s" },
            self.tabs.entries[index].title(),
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
            items,
            vec![
                choice(ALLOW_ONCE, "Apply fields", ChoiceKind::AllowOnce),
                choice(REJECT, "Reject", ChoiceKind::RejectOnce),
            ],
        );
        self.agent.waiting.insert(request, call);
        cx.notify();
    }

    fn apply_form_fill(&mut self, request: &Request, cx: &mut Context<Self>) -> Reply {
        let Request::FillForm { path, fields } = request else {
            return refuse("Not a form fill request.");
        };
        let index = match self.tab_for(Some(path)) {
            Ok(index) => index,
            Err(reply) => return reply,
        };
        if let Err(reply) = self.check_highlight(index, 1) {
            return reply;
        }
        let tab = &mut self.tabs.entries[index];
        for update in fields {
            tab.edits.push(Edit::FormFill(update.clone()));
        }
        tab.undone.clear();
        let title = tab.title();
        self.schedule_autosave(cx);
        cx.notify();
        Reply::Done {
            message: format!(
                "Queued {} form field update{} for {}. Save to write them into the PDF.",
                fields.len(),
                if fields.len() == 1 { "" } else { "s" },
                title
            ),
        }
    }

    pub(super) fn receive_redaction(&mut self, call: Call, cx: &mut Context<Self>) {
        let Request::Redact { marks } = &call.request else {
            return;
        };
        let indices = match self.check_marks(marks) {
            Ok(indices) => indices,
            Err(reply) => return call.answer(reply),
        };
        let labels = self.tab_labels();
        let items = marks
            .iter()
            .zip(&indices)
            .map(|(mark, index)| {
                let mut short: String = mark.quote.chars().take(MAX_QUOTED_CHARS).collect();
                if short.len() < mark.quote.len() {
                    short.push_str("...");
                }
                (
                    labels[*index].clone(),
                    format!("p. {} \u{201c}{short}\u{201d}", mark.page),
                )
            })
            .collect();
        let title = format!(
            "Mark {} redaction{} from {}? Saving will permanently remove the underlying text and pixels.",
            marks.len(),
            if marks.len() == 1 { "" } else { "s" },
            self.agent.name,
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
            items,
            vec![
                choice(ALLOW_ONCE, "Mark redactions", ChoiceKind::AllowOnce),
                choice(REJECT, "Reject", ChoiceKind::RejectOnce),
            ],
        );
        self.agent.waiting.insert(request, call);
        cx.notify();
    }

    fn apply_redaction(&mut self, request: &Request, cx: &mut Context<Self>) -> Reply {
        let Request::Redact { marks } = request else {
            return refuse("Not a redaction request.");
        };
        let indices = match self.check_marks(marks) {
            Ok(indices) => indices,
            Err(reply) => return reply,
        };
        let mut done = Vec::with_capacity(marks.len());
        for (mark, index) in marks.iter().zip(indices) {
            let rects: Vec<TextRect> = mark
                .rects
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
                continue;
            }
            let tab = &mut self.tabs.entries[index];
            tab.edits
                .push(Edit::Redaction(crate::pdf::redact::Redaction {
                    page: mark.page - 1,
                    quote: mark.quote.clone(),
                    rects,
                }));
            tab.undone.clear();
            done.push(format!("page {} of {}", mark.page, tab.title()));
        }
        self.schedule_autosave(cx);
        cx.notify();
        Reply::Done {
            message: format!(
                "Marked redactions on {}. Saving the PDF will permanently remove the redacted text and pixels.",
                done.join("; ")
            ),
        }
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
        let reply = match (&call.request, choice.as_deref()) {
            (Request::AddNote { .. }, Some(ALLOW_ALWAYS)) => {
                self.agent.allow_notes = true;
                self.apply_notes(&call.request, cx)
            }
            (Request::AddNote { .. }, Some(ALLOW_ONCE)) => self.apply_notes(&call.request, cx),
            (Request::AddNote { .. }, _) => refuse("The user declined this note."),
            (Request::FillForm { .. }, Some(ALLOW_ONCE)) => self.apply_form_fill(&call.request, cx),
            (Request::FillForm { .. }, _) => refuse("The user declined filling the form."),
            (Request::Redact { .. }, Some(ALLOW_ONCE)) => self.apply_redaction(&call.request, cx),
            (Request::Redact { .. }, _) => refuse("The user declined marking redactions."),
            (_, Some(ALLOW_ALWAYS)) => {
                self.agent.allow_highlights = true;
                self.apply_highlight(&call.request, cx)
            }
            (_, Some(ALLOW_ONCE)) => self.apply_highlight(&call.request, cx),
            (_, _) => refuse("The user declined this highlight."),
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
        let Request::Highlight { marks } = request else {
            return refuse("Not a highlight request.");
        };
        let indices = match self.check_marks(marks) {
            Ok(indices) => indices,
            Err(reply) => return reply,
        };
        let mut placed = Vec::with_capacity(marks.len());
        for mark in marks {
            let rects: Vec<TextRect> = mark
                .rects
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
                return refuse(format!(
                    "The passage on page {} has no position on the page. Nothing was highlighted.",
                    mark.page
                ));
            }
            placed.push(rects);
        }
        let mut done = Vec::with_capacity(marks.len());
        for ((mark, index), rects) in marks.iter().zip(indices).zip(placed) {
            let tab = &mut self.tabs.entries[index];
            tab.edits.push(Edit::Markup(Markup {
                kind: MarkupKind::Highlight,
                color: Marker::ALL[0],
                quote: mark.quote.clone(),
                pages: vec![PageMarks {
                    page: mark.page - 1,
                    rects,
                }],
            }));
            tab.undone.clear();
            done.push(format!("page {} of {}", mark.page, tab.title()));
        }
        if done.len() > 1 {
            self.agent.conversation.notice(format!(
                "{} highlights added: {}.",
                done.len(),
                done.join(", ")
            ));
        }
        self.schedule_autosave(cx);
        cx.notify();
        Reply::Done {
            message: format!(
                "Highlighted on {}. Each is an unsaved change the user can undo or save.",
                done.join("; ")
            ),
        }
    }

    fn apply_notes(&mut self, request: &Request, cx: &mut Context<Self>) -> Reply {
        let Request::AddNote { notes } = request else {
            return refuse("Not a note request.");
        };
        let indices = match self.check_notes(notes) {
            Ok(indices) => indices,
            Err(reply) => return reply,
        };
        let mut done = Vec::with_capacity(notes.len());
        for (item, index) in notes.iter().zip(indices) {
            let tab = &mut self.tabs.entries[index];
            let bounds = TextRect {
                left: item.rect[0].clamp(0.0, 0.96),
                top: item.rect[1].clamp(0.0, 0.96),
                right: item.rect[2].clamp(0.04, 1.0),
                bottom: item.rect[3].clamp(0.04, 1.0),
            };
            tab.edits.push(Edit::Note(Note {
                page: item.page - 1,
                bounds,
                color: 0x1f6feb,
                quote: item.quote.clone(),
                body: item.body.clone(),
            }));
            tab.undone.clear();
            done.push(format!("page {} of {}", item.page, tab.title()));
        }
        self.schedule_autosave(cx);
        cx.notify();
        Reply::Done {
            message: format!(
                "Added note on {}. Each is an unsaved change the user can undo or save.",
                done.join("; ")
            ),
        }
    }

    fn tab_info(&self, index: usize) -> TabInfo {
        let tab = &self.tabs.entries[index];
        TabInfo {
            path: tab.path.to_string_lossy().into_owned(),
            title: tab.title(),
            page: tab.page + 1,
            page_count: tab.count,
            locked: tab.lock.is_some(),
            active: index == self.tabs.active,
        }
    }

    fn unshared(&self, index: usize) -> Reply {
        refuse(format!(
            "{} is open in Likoma but the user has not shared it with you. Ask them to add it to the context.",
            self.tabs.entries[index].title()
        ))
    }

    fn tab_for(&self, path: Option<&str>) -> Result<usize, Reply> {
        match path {
            Some(path) => {
                let path = PathBuf::from(path);
                let path = path.canonicalize().unwrap_or(path);
                let index = self
                    .tabs
                    .entries
                    .iter()
                    .position(|tab| tab.path == path)
                    .ok_or_else(|| refuse(format!("{} is not open in Likoma.", path.display())))?;
                if self.is_shared(index) {
                    Ok(index)
                } else {
                    Err(self.unshared(index))
                }
            }
            None if self.tabs.entries.is_empty() => Err(refuse("No document is open in Likoma.")),
            None if !self.is_shared(self.tabs.active) => Err(self.unshared(self.tabs.active)),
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
                Ok(index) => Reply::Tab(self.tab_info(index)),
                Err(reply) => reply,
            },
            Request::Tabs => Reply::Tabs(OpenDocuments {
                documents: self
                    .shared_tabs()
                    .into_iter()
                    .map(|index| self.tab_info(index))
                    .collect(),
            }),
            Request::Selection => {
                if let Err(reply) = self.tab_for(None) {
                    return reply;
                }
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
            Request::Password { path } => match self.tab_for(Some(path)) {
                Ok(index) => {
                    let tab = &self.tabs.entries[index];
                    let password = if tab.lock.is_none() {
                        tab.unlocked_password.clone()
                    } else {
                        None
                    };
                    Reply::Password { password }
                }
                Err(reply) => reply,
            },
            Request::Highlight { .. } => self.apply_highlight(request, cx),
            Request::AddNote { .. } => self.apply_notes(request, cx),
            Request::FillForm { .. } => self.apply_form_fill(request, cx),
            Request::Redact { .. } => self.apply_redaction(request, cx),
        }
    }
}
