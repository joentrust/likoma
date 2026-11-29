use super::Reader;
use crate::agent::conversation::{Source, labels};
use gpui::Context;
use std::collections::BTreeSet;

impl Reader {
    pub(super) fn tab_labels(&self) -> Vec<String> {
        let titles: Vec<String> = self.tabs.entries.iter().map(|tab| tab.title()).collect();
        labels(&titles)
    }

    pub(super) fn is_shared(&self, index: usize) -> bool {
        let Some(tab) = self.tabs.entries.get(index) else {
            return false;
        };
        match &self.agent.scope {
            None => index == self.tabs.active,
            Some(sessions) => sessions.contains(&tab.session),
        }
    }

    pub(super) fn shared_tabs(&self) -> Vec<usize> {
        let active = self.tabs.active;
        let mut shared: Vec<usize> = (0..self.tabs.entries.len())
            .filter(|index| self.is_shared(*index))
            .collect();
        if let Some(position) = shared.iter().position(|index| *index == active) {
            shared.remove(position);
            shared.insert(0, active);
        }
        shared
    }

    pub(super) fn sources(&self, indices: &[usize]) -> Vec<(Source, usize)> {
        let labels = self.tab_labels();
        indices
            .iter()
            .filter_map(|index| {
                let tab = self.tabs.entries.get(*index)?;
                Some((
                    Source {
                        label: labels[*index].clone(),
                        path: tab.path.clone(),
                    },
                    tab.page + 1,
                ))
            })
            .collect()
    }

    pub(super) fn toggle_shared(&mut self, session: u64, cx: &mut Context<Self>) {
        let mut sessions = self.agent.scope.clone().unwrap_or_else(|| {
            self.tabs
                .current()
                .map(|tab| tab.session)
                .into_iter()
                .collect()
        });
        if !sessions.remove(&session) {
            sessions.insert(session);
        }
        self.agent.scope = (!sessions.is_empty()).then_some(sessions);
        cx.notify();
    }

    pub(super) fn share_all(&mut self, cx: &mut Context<Self>) {
        let sessions: BTreeSet<u64> = self.tabs.entries.iter().map(|tab| tab.session).collect();
        self.agent.scope = (!sessions.is_empty()).then_some(sessions);
        cx.notify();
    }

    pub(super) fn forget_tab(&mut self, session: u64, label: String) {
        if self.agent.back.is_some_and(|(back, _)| back == session) {
            self.agent.back = None;
        }
        let Some(sessions) = self.agent.scope.as_mut() else {
            return;
        };
        if !sessions.remove(&session) {
            return;
        }
        if sessions.is_empty() {
            self.agent.scope = None;
        }
        if !self.agent.conversation.entries.is_empty() {
            self.agent.conversation.notice(format!(
                "{label} was closed and left the context. Its citations reopen the file."
            ));
        }
    }
}
