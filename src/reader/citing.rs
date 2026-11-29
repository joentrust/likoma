use super::Reader;
use crate::pdf::{
    markup,
    text::{PageText, TextRect},
};
use gpui::{Context, Window};
use std::ops::Range;
use std::path::PathBuf;

const MIN_MATCHED_WORDS: usize = 3;
const WINDOW_LINES: usize = 3;
const COMMON: [&str; 28] = [
    "with", "that", "this", "from", "have", "shall", "will", "were", "been", "their", "which",
    "these", "those", "other", "also", "into", "than", "then", "such", "upon", "under", "each",
    "they", "there", "where", "when", "page", "pages",
];

pub(super) struct Cited {
    pub session: u64,
    pub page: usize,
    pub words: Vec<String>,
    pub rects: Option<Vec<TextRect>>,
    pub shown: bool,
}

fn words(text: &str) -> Vec<String> {
    let mut found: Vec<String> = text
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| word.chars().count() >= 4)
        .map(str::to_lowercase)
        .filter(|word| !COMMON.contains(&word.as_str()))
        .collect();
    found.sort();
    found.dedup();
    found
}

pub(super) fn cited_words(
    content: &str,
    references: &[Range<usize>],
    clicked: usize,
) -> Vec<String> {
    let mut cleaned: Vec<char> = Vec::with_capacity(content.len());
    let mut position = 0;
    for (index, character) in content.char_indices() {
        if references.iter().any(|range| range.contains(&index)) {
            if references
                .get(clicked)
                .is_some_and(|range| range.start == index)
            {
                position = cleaned.len();
            }
            cleaned.push(' ');
        } else {
            cleaned.push(character);
        }
    }
    let ends = |index: usize| {
        matches!(cleaned[index], '.' | '!' | '?' | ';')
            && cleaned
                .get(index + 1)
                .is_none_or(|next| next.is_whitespace())
    };
    let mut start = position.min(cleaned.len());
    while start > 0 && !ends(start - 1) {
        start -= 1;
    }
    let mut end = position.min(cleaned.len());
    while end < cleaned.len() && !ends(end) {
        end += 1;
    }
    let sentence: String = cleaned[start..end].iter().collect();
    let chosen = words(&sentence);
    if chosen.len() >= MIN_MATCHED_WORDS {
        chosen
    } else {
        words(&cleaned.iter().collect::<String>())
    }
}

fn line_ranges(text: &PageText) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, glyph) in text.glyphs.iter().enumerate() {
        if glyph.value == '\n' {
            if index > start {
                lines.push(start..index);
            }
            start = index + 1;
        }
    }
    if start < text.glyphs.len() {
        lines.push(start..text.glyphs.len());
    }
    lines
}

pub(super) fn passage(text: &PageText, wanted: &[String]) -> Vec<TextRect> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let lines = line_ranges(text);
    let line_words: Vec<Vec<String>> = lines
        .iter()
        .map(|range| words(&text.content(range.clone())))
        .collect();
    let mut best: Option<(usize, usize, Range<usize>)> = None;
    for first in 0..lines.len() {
        for last in first..(first + WINDOW_LINES).min(lines.len()) {
            let matched = wanted
                .iter()
                .filter(|word| {
                    line_words[first..=last]
                        .iter()
                        .any(|line| line.contains(word))
                })
                .count();
            let span = last - first;
            let better = match &best {
                None => true,
                Some((score, length, _)) => {
                    matched > *score || (matched == *score && span < *length)
                }
            };
            if better {
                best = Some((matched, span, lines[first].start..lines[last].end));
            }
        }
    }
    match best {
        Some((matched, _, range))
            if matched >= MIN_MATCHED_WORDS && matched * 10 >= wanted.len() * 3 =>
        {
            markup::lines(&text.glyphs[range])
        }
        _ => Vec::new(),
    }
}

impl Reader {
    pub(super) fn cite(
        &mut self,
        path: Option<PathBuf>,
        page: usize,
        words: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if page == 0 {
            return;
        }
        let find = |reader: &Self, path: &PathBuf| {
            reader.tabs.entries.iter().position(|tab| &tab.path == path)
        };
        let index = match path {
            None => self.tabs.active,
            Some(path) => match find(self, &path) {
                Some(index) => index,
                None => {
                    if !path.exists() {
                        self.notice = Some(format!("{} is no longer on disk.", path.display()));
                        cx.notify();
                        return;
                    }
                    let from = self.tabs.current().map(|tab| (tab.session, tab.page));
                    self.open_paths(vec![path.clone()], window, cx);
                    self.agent.back = from;
                    match find(self, &path) {
                        Some(index) => index,
                        None => return,
                    }
                }
            },
        };
        let Some(session) = self.tabs.entries.get(index).map(|tab| tab.session) else {
            return;
        };
        if index != self.tabs.active {
            self.agent.back = self.tabs.current().map(|tab| (tab.session, tab.page));
            self.activate_tab(index, window, cx);
        }
        self.cited = Some(Cited {
            session,
            page: page - 1,
            words,
            rects: None,
            shown: false,
        });
        self.resolve_citation(window, cx);
        cx.notify();
    }

    pub(super) fn return_from_citation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((session, page)) = self.agent.back.take() else {
            return;
        };
        self.cited = None;
        if let Some(index) = self
            .tabs
            .entries
            .iter()
            .position(|tab| tab.session == session)
        {
            self.activate_tab(index, window, cx);
            self.jump(page, None, window, cx);
        }
        cx.notify();
    }

    pub(super) fn resolve_citation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cited) = self.cited.as_ref() else {
            return;
        };
        if cited.shown && cited.rects.is_some() {
            return;
        }
        let Some(tab) = self.tabs.current() else {
            self.cited = None;
            return;
        };
        if tab.session != cited.session {
            self.cited = None;
            return;
        }
        if !cited.shown {
            if tab.count == 0 {
                return;
            }
            let page = cited.page;
            if page >= tab.count {
                self.cited = None;
                return;
            }
            if let Some(cited) = self.cited.as_mut() {
                cited.shown = true;
            }
            self.jump(page, None, window, cx);
        }
        let Some(page) = self.cited.as_ref().map(|cited| cited.page) else {
            return;
        };
        let rects = match self.page_text(page) {
            Some(Ok(text)) => passage(
                text,
                &self
                    .cited
                    .as_ref()
                    .map(|cited| cited.words.clone())
                    .unwrap_or_default(),
            ),
            Some(Err(_)) => Vec::new(),
            None => return,
        };
        if let Some(cited) = self.cited.as_mut() {
            cited.rects = Some(rects);
        }
    }

    pub(super) fn cited_rects(&self, page: usize) -> &[TextRect] {
        let session = self.tabs.current().map(|tab| tab.session);
        self.cited
            .as_ref()
            .filter(|cited| Some(cited.session) == session && cited.page == page)
            .and_then(|cited| cited.rects.as_deref())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::text::{Geometry, Glyph};

    fn page(lines: &[&str]) -> PageText {
        let mut glyphs = Vec::new();
        for (row, line) in lines.iter().enumerate() {
            let top = 0.1 + row as f32 * 0.05;
            for (column, value) in line.chars().enumerate() {
                let left = 0.1 + column as f32 * 0.01;
                glyphs.push(Glyph {
                    value,
                    bounds: Some(TextRect {
                        left,
                        top,
                        right: left + 0.01,
                        bottom: top + 0.03,
                    }),
                    direction: [1.0, 0.0],
                });
            }
            glyphs.push(Glyph {
                value: '\n',
                bounds: None,
                direction: [1.0, 0.0],
            });
        }
        PageText {
            glyphs,
            links: Vec::new(),
            geometry: Geometry::UNIT,
        }
    }

    #[test]
    fn citation_words_come_from_the_cited_sentence() {
        let content = "Rent rises yearly. Either party may end the lease at year three with six months notice (p. 4). Repairs fall to the tenant (p. 5).";
        let references: Vec<Range<usize>> = crate::agent::conversation::page_references(content)
            .into_iter()
            .map(|(range, _)| range)
            .collect();
        let words = cited_words(content, &references, 0);
        assert!(words.contains(&"lease".to_string()));
        assert!(words.contains(&"months".to_string()));
        assert!(!words.contains(&"rent".to_string()));
        assert!(!words.contains(&"repairs".to_string()));
        let second = cited_words(content, &references, 1);
        assert!(second.contains(&"repairs".to_string()));
        assert!(second.contains(&"tenant".to_string()));
    }

    #[test]
    fn passage_outlines_the_best_matching_lines_or_nothing() {
        let text = page(&[
            "11. Use of Premises for general office purposes.",
            "12.1 Either party may terminate this Lease on the third",
            "anniversary by giving not less than six months notice.",
            "13. Rent Review in line with the price index.",
        ]);
        let words = words("Either party can end the lease at year three with six months' notice");
        let rects = passage(&text, &words);
        assert_eq!(rects.len(), 2);
        assert!((rects[0].top - 0.15).abs() < 0.001);
        assert!((rects[1].top - 0.2).abs() < 0.001);
        assert!(
            passage(
                &text,
                &self::words("Completely unrelated phrase about gardens")
            )
            .is_empty()
        );
        assert!(passage(&text, &[]).is_empty());
    }
}
