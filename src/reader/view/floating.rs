use super::super::{
    Reader,
    actions::*,
    chrome::{Input, Layout, Mode, Overlay, PageColour, Panel, Tool},
    commands::modifier,
};
use crate::pdf::markup::MarkupKind;
use crate::ui::{
    field::TextField,
    icon::Icon,
    kit::clickable,
    kit::{RADIUS, Status, Tone, dot, floating, icon, icon_button, kbd, label, separator, status},
    theme::{Marker, Theme},
};
use gpui::{
    AnyElement, Context, Corner, Div, FontWeight, Hsla, IntoElement, SharedString, Window,
    anchored, deferred, div, point, prelude::*, px,
};

pub(super) fn field(theme: &Theme, value: &TextField, placeholder: &str, focused: bool) -> Div {
    let empty = value.text.is_empty();
    let text = |content: &str| {
        div()
            .flex_none()
            .text_color(theme.ink)
            .child(content.to_string())
    };
    div()
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .when(empty, |field| {
            field
                .when(focused, |field| field.child(caret(theme)))
                .child(div().text_color(theme.faint).child(placeholder.to_string()))
        })
        .when(!empty, |field| {
            field
                .child(text(value.before_cursor()))
                .when(focused, |field| field.child(caret(theme)))
                .child(text(value.after_cursor()))
        })
}

fn caret(theme: &Theme) -> Div {
    div().w(px(1.5)).h(px(16.0)).mx(px(1.0)).bg(theme.accent)
}

fn layer_top_center(child: impl IntoElement) -> Div {
    div()
        .absolute()
        .top(px(14.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(child)
}

fn layer_bottom_center(bottom: f32, child: impl IntoElement) -> Div {
    div()
        .absolute()
        .bottom(px(bottom))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(child)
}

fn menu_item(
    id: impl Into<gpui::ElementId>,
    text: impl Into<SharedString>,
    checked: bool,
    hint: Option<String>,
    theme: &Theme,
) -> gpui::Stateful<Div> {
    let hover = theme.hover;
    clickable(id)
        .h(px(30.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .rounded(px(RADIUS))
        .text_color(if checked {
            theme.accent_strong
        } else {
            theme.ink
        })
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(dot(
            if checked {
                theme.accent_strong
            } else {
                gpui::transparent_black()
            },
            6.0,
        ))
        .child(div().flex_1().child(text.into()))
        .children(hint.map(|hint| kbd(theme, hint)))
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::Select => "Selecting annotations",
            Self::Highlight => "Highlighting",
            Self::Underline => "Underlining",
            Self::Strike => "Strikethrough",
            Self::Note => "Adding notes",
            Self::Draw => "Drawing",
            Self::Shape => "Drawing shapes",
            Self::Text => "Adding text boxes",
            Self::Check => "Checkmark",
            Self::Cross => "Cross",
            Self::Oval => "Circle",
            Self::Date => "Date",
            Self::Stamp => "Adding stamps",
        }
    }
}

impl Reader {
    pub(super) fn floating_layers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if self.presenting.is_some() {
            let theme = self.chrome.theme;
            let (page, count) = self
                .tabs
                .current()
                .map_or((0, 0), |tab| (tab.page + 1, tab.count));
            let keys = |keys: &[&'static str], text: &'static str| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .children(keys.iter().map(|key| kbd(&theme, *key)))
                    .child(text)
            };
            return vec![
                layer_bottom_center(
                    14.0,
                    floating(&theme)
                        .id("presentation-hint")
                        .px(px(12.0))
                        .py(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(16.0))
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child(
                            div()
                                .font_family(Theme::mono_font())
                                .child(format!("{page} / {count}")),
                        )
                        .child(keys(&["Left", "Right"], "pages"))
                        .child(keys(&["Esc"], "exit")),
                )
                .into_any_element(),
            ];
        }
        let mut layers = Vec::new();
        let has_document = self.has_document();
        let reading = has_document && self.chrome.mode != Mode::Organize;
        if has_document && self.chrome.mode == Mode::Annotate {
            let stamps = (self.chrome.overlay == Overlay::Stamps).then(|| {
                div()
                    .absolute()
                    .top(px(44.0))
                    .right(px(110.0))
                    .child(self.stamps(cx))
            });
            let marks = (self.chrome.overlay == Overlay::Marks).then(|| {
                div()
                    .absolute()
                    .top(px(44.0))
                    .right(px(160.0))
                    .child(self.marks_menu(cx))
            });
            let sign_menu = (self.chrome.overlay == Overlay::SignMenu).then(|| {
                div()
                    .absolute()
                    .top(px(44.0))
                    .right(px(72.0))
                    .child(self.sign_menu(cx))
            });
            layers.push(
                layer_top_center(
                    div()
                        .relative()
                        .child(self.tools(cx))
                        .children(stamps)
                        .children(marks)
                        .children(sign_menu),
                )
                .into_any_element(),
            );
        } else if has_document
            && self.chrome.mode == Mode::Read
            && let Some(tab) = self.tabs.current()
            && !tab.form_fields.is_empty()
        {
            let count = tab.form_fields.len();
            let theme = self.chrome.theme;
            layers.push(
                layer_top_center(
                    floating(&theme)
                        .id("form-pill")
                        .occlude()
                        .px(px(10.0))
                        .py(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(px(12.0))
                        .child(div().text_color(theme.ink).child(format!(
                            "{count} form field{} · Click boxes on page to tick",
                            if count == 1 { "" } else { "s" }
                        )))
                        .child(separator(&theme))
                        .child(
                            icon_button("form-annotate", Icon::Pen, &theme, Tone::Plain, true)
                                .child("Fill & Sign")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_mode(Mode::Annotate, window, cx)
                                })),
                        ),
                )
                .into_any_element(),
            );
        }
        if reading && self.chrome.find_open {
            layers.push(
                div()
                    .absolute()
                    .top(px(if self.chrome.mode == Mode::Annotate {
                        62.0
                    } else {
                        14.0
                    }))
                    .right(px(20.0))
                    .child(self.find_bar(cx))
                    .into_any_element(),
            );
        }
        if reading {
            let menu = match self.chrome.overlay {
                Overlay::ZoomMenu => Some(
                    div()
                        .absolute()
                        .bottom(px(44.0))
                        .left(px(101.0))
                        .child(self.zoom_menu(cx))
                        .into_any_element(),
                ),
                Overlay::ViewMenu => Some(
                    div()
                        .absolute()
                        .bottom(px(44.0))
                        .right_0()
                        .child(self.view_menu(cx))
                        .into_any_element(),
                ),
                _ => None,
            };
            layers.push(
                layer_bottom_center(20.0, div().relative().child(self.hud(cx)).children(menu))
                    .into_any_element(),
            );
        }
        if let Some(popover) = self.selection_popover(window, cx) {
            layers.push(popover);
        }
        if let Some(toast) = self.toast_element(cx) {
            layers.push(
                div()
                    .absolute()
                    .right(px(20.0))
                    .bottom(px(if reading { 72.0 } else { 20.0 }))
                    .child(toast)
                    .into_any_element(),
            );
        }
        layers
    }

    fn hud(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.chrome.theme;
        let tab = self.tabs.current();
        let page = tab.map_or(0, |tab| tab.page);
        let count = tab.map_or(0, |tab| tab.count);
        let zoom = tab.and_then(|tab| tab.zoom);
        let zoom_label = zoom.map_or_else(
            || {
                self.image.as_ref().map_or("Fit".to_string(), |image| {
                    format!("{:.0}%", image.zoom_percent)
                })
            },
            |zoom| format!("{zoom}%"),
        );
        let editing = self.chrome.input == Input::Page;
        let hover = theme.hover;
        floating(&theme)
            .id("hud")
            .occlude()
            .p(px(4.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(
                icon_button("previous", Icon::ChevronLeft, &theme, Tone::Plain, page > 0)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Previous), cx)),
            )
            .child(
                clickable("page-input")
                    .h(px(28.0))
                    .w(px(76.0))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .rounded(px(RADIUS))
                    .font_family(Theme::mono_font())
                    .text_size(px(12.0))
                    .when(editing, |input| {
                        input.bg(theme.canvas).border_1().border_color(theme.accent)
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(|this, _, _, cx| this.start_page_input(cx)))
                    .child(if editing {
                        field(
                            &theme,
                            &self.chrome.page_input,
                            &(page + 1).to_string(),
                            true,
                        )
                        .into_any_element()
                    } else {
                        div()
                            .text_color(theme.ink)
                            .child((page + 1).to_string())
                            .into_any_element()
                    })
                    .child(div().text_color(theme.faint).child(format!("/ {count}"))),
            )
            .child(
                icon_button(
                    "next",
                    Icon::ChevronRight,
                    &theme,
                    Tone::Plain,
                    page + 1 < count,
                )
                .on_click(|_, window, cx| window.dispatch_action(Box::new(Next), cx)),
            )
            .child(separator(&theme))
            .child(
                icon_button(
                    "zoom-out",
                    Icon::Minus,
                    &theme,
                    Tone::Plain,
                    zoom != Some(25),
                )
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ZoomOut), cx)),
            )
            .child(
                clickable("zoom-presets")
                    .h(px(28.0))
                    .w(px(56.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS))
                    .font_family(Theme::mono_font())
                    .text_size(px(12.0))
                    .text_color(if self.chrome.overlay == Overlay::ZoomMenu {
                        theme.accent_strong
                    } else {
                        theme.ink
                    })
                    .when(self.chrome.overlay == Overlay::ZoomMenu, |button| {
                        button.bg(theme.accent_soft)
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(|this, _, _, cx| this.set_overlay(Overlay::ZoomMenu, cx)))
                    .child(zoom_label),
            )
            .child(
                icon_button(
                    "zoom-in",
                    Icon::Plus,
                    &theme,
                    Tone::Plain,
                    zoom != Some(400),
                )
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ZoomIn), cx)),
            )
            .child(separator(&theme))
            .child(
                icon_button("bookmark", Icon::Bookmark, &theme, Tone::Plain, true)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Bookmark), cx)),
            )
            .child(
                icon_button(
                    "view-options",
                    Icon::Layout,
                    &theme,
                    if self.chrome.overlay == Overlay::ViewMenu {
                        Tone::Active
                    } else {
                        Tone::Plain
                    },
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_overlay(Overlay::ViewMenu, cx))),
            )
            .when_some(self.citation_return(), |bar, text| {
                let strong = theme.accent_strong;
                bar.child(separator(&theme)).child(
                    clickable("citation-back")
                        .h(px(28.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS))
                        .text_size(px(12.0))
                        .text_color(strong)
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover))
                        .child(text)
                        .on_click(
                            cx.listener(|this, _, window, cx| {
                                this.return_from_citation(window, cx)
                            }),
                        ),
                )
            })
    }

    pub(in crate::reader) fn citation_return(&self) -> Option<String> {
        let (session, page) = self.agent.back?;
        if self
            .tabs
            .current()
            .is_some_and(|tab| tab.session == session)
        {
            return None;
        }
        let index = self
            .tabs
            .entries
            .iter()
            .position(|tab| tab.session == session)?;
        let label = self.tab_labels().swap_remove(index);
        Some(format!("Back to {label}, p. {}", page + 1))
    }

    fn zoom_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.chrome.theme;
        let zoom = self.tabs.current().and_then(|tab| tab.zoom);
        let m = modifier();
        floating(&theme)
            .id("zoom-menu")
            .occlude()
            .w(px(220.0))
            .p(px(6.0))
            .flex()
            .flex_col()
            .child(self.zoom_field(&theme))
            .child(
                menu_item(
                    "fit-page",
                    "Fit page",
                    false,
                    Some(format!("{m} 9")),
                    &theme,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.chrome.overlay = Overlay::None;
                    window.dispatch_action(Box::new(FitPage), cx);
                    cx.notify();
                })),
            )
            .child(
                menu_item(
                    "fit-width",
                    "Fit width",
                    zoom.is_none(),
                    Some(format!("{m} 0")),
                    &theme,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.chrome.overlay = Overlay::None;
                    this.set_zoom(None, window, cx)
                })),
            )
            .child(
                menu_item(
                    "actual-size",
                    "Actual size",
                    zoom == Some(100),
                    Some(format!("{m} 1")),
                    &theme,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.chrome.overlay = Overlay::None;
                    this.set_zoom(Some(100), window, cx)
                })),
            )
            .child(div().h(px(1.0)).my(px(6.0)).mx(px(4.0)).bg(theme.hairline))
            .children([50u32, 100, 200, 400].into_iter().map(|level| {
                menu_item(
                    ("zoom", level as usize),
                    format!("{level}%"),
                    zoom == Some(level),
                    None,
                    &theme,
                )
                .font_family(Theme::mono_font())
                .text_size(px(12.0))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.chrome.overlay = Overlay::None;
                    this.set_zoom(Some(level), window, cx)
                }))
            }))
    }

    fn zoom_field(&self, theme: &Theme) -> Div {
        let field = &self.chrome.zoom_input;
        let focused = self.chrome.input == Input::Zoom;
        let invalid = self.chrome.zoom_invalid;
        let digits = |text: &str| {
            div()
                .flex_none()
                .text_color(theme.ink)
                .child(text.to_string())
        };
        let value = if field.selected() {
            div().child(digits(&field.text).bg(theme.select).rounded(px(2.0)))
        } else {
            div()
                .flex()
                .items_center()
                .child(digits(field.before_cursor()))
                .when(focused, |value| value.child(caret(theme)))
                .child(digits(field.after_cursor()))
        };
        div()
            .flex()
            .flex_col()
            .child(
                div().px(px(4.0)).pt(px(4.0)).pb(px(8.0)).child(
                    div()
                        .h(px(30.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .justify_end()
                        .rounded(px(RADIUS))
                        .border_1()
                        .border_color(if invalid {
                            theme.fail
                        } else if focused {
                            theme.accent
                        } else {
                            theme.hairline
                        })
                        .bg(theme.canvas)
                        .font_family(Theme::mono_font())
                        .text_size(px(12.0))
                        .child(value)
                        .child(div().pl(px(2.0)).text_color(theme.muted).child("%")),
                ),
            )
            .when(invalid, |entry| {
                entry.child(
                    div()
                        .px(px(6.0))
                        .pb(px(6.0))
                        .text_size(px(11.0))
                        .text_color(theme.fail)
                        .child("Enter a zoom from 25 to 400 percent."),
                )
            })
    }

    fn view_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.chrome.theme;
        let m = modifier();
        let item = |id: &'static str,
                    text: &'static str,
                    checked: bool,
                    hint: Option<String>,
                    feature: &'static str| {
            menu_item(id, text, checked, hint, &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.chrome.overlay = Overlay::None;
                    if !checked {
                        this.unavailable(feature, cx);
                    }
                    cx.notify();
                },
            ))
        };
        let current = self.chrome.layout;
        let layout_item = |id: &'static str, text: &'static str, layout: Layout| {
            menu_item(id, text, current == layout, None, &theme).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.chrome.overlay = Overlay::None;
                    this.set_layout(layout, window, cx);
                },
            ))
        };
        let colour = self.chrome.page_colour;
        let colour_item = |id: &'static str, text: &'static str, choice: PageColour| {
            menu_item(id, text, colour == choice, None, &theme).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.chrome.overlay = Overlay::None;
                    this.set_page_colour(choice, window, cx);
                },
            ))
        };
        floating(&theme)
            .id("view-menu")
            .occlude()
            .w(px(240.0))
            .p(px(6.0))
            .flex()
            .flex_col()
            .child(label(&theme, "Layout").px(px(8.0)).pt(px(6.0)).pb(px(4.0)))
            .child(layout_item("single", "Single page", Layout::Single))
            .child(layout_item("continuous", "Continuous", Layout::Continuous))
            .child(layout_item("two-pages", "Two pages", Layout::TwoPages))
            .child(layout_item(
                "cover",
                "Two pages, cover first",
                Layout::CoverFirst,
            ))
            .child(item(
                "split",
                "Split view",
                false,
                Some(format!("{m} \\")),
                "Split view",
            ))
            .child(div().h(px(1.0)).my(px(6.0)).mx(px(4.0)).bg(theme.hairline))
            .child(
                label(&theme, "Page colour")
                    .px(px(8.0))
                    .pt(px(6.0))
                    .pb(px(4.0)),
            )
            .child(colour_item("original", "Original", PageColour::Original))
            .child(colour_item("night", "Night", PageColour::Night))
            .child(colour_item("sepia", "Sepia", PageColour::Sepia))
            .child(div().h(px(1.0)).my(px(6.0)).mx(px(4.0)).bg(theme.hairline))
            .child(
                menu_item(
                    "magnifier",
                    "Magnifier",
                    self.chrome.magnifier,
                    Some(format!("{m} Shift M")),
                    &theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.chrome.overlay = Overlay::None;
                    this.toggle_magnifier(cx);
                })),
            )
            .child(
                menu_item(
                    "present",
                    "Presentation",
                    false,
                    Some(format!("{m} Shift P")),
                    &theme,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.chrome.overlay = Overlay::None;
                    this.toggle_presentation(window, cx);
                })),
            )
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.chrome.theme;
        let focused = self.chrome.input == Input::Find;
        let option = |id: &'static str, text: &'static str, whole_word: bool, pressed: bool| {
            let hover = theme.hover;
            clickable(id)
                .h(px(28.0))
                .min_w(px(26.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS))
                .font_family(Theme::mono_font())
                .text_size(px(11.0))
                .text_color(if pressed {
                    theme.accent_strong
                } else {
                    theme.muted
                })
                .when(pressed, |button| button.bg(theme.accent_soft))
                .cursor_pointer()
                .when(!pressed, |button| {
                    button.hover(move |style| style.bg(hover))
                })
                .on_click(
                    cx.listener(move |this, _, _, cx| this.toggle_find_option(whole_word, cx)),
                )
                .child(text)
        };
        let summary = self
            .search
            .as_ref()
            .map(|search| search.summary())
            .unwrap_or_default();
        floating(&theme)
            .id("find-bar")
            .occlude()
            .w(px(420.0))
            .p(px(4.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(div().pl(px(6.0)).child(icon(Icon::Search, theme.muted)))
            .child(
                clickable("find-field")
                    .flex_1()
                    .min_w_0()
                    .h(px(28.0))
                    .px(px(4.0))
                    .flex()
                    .items_center()
                    .cursor_text()
                    .on_click(cx.listener(|this, _, _, cx| this.open_find(cx)))
                    .child(field(
                        &theme,
                        &self.chrome.find,
                        "Find in document",
                        focused,
                    )),
            )
            .child(
                div()
                    .px(px(6.0))
                    .font_family(Theme::mono_font())
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .whitespace_nowrap()
                    .child(summary),
            )
            .child(option("match-case", "Aa", false, self.chrome.find_case))
            .child(option("whole-word", "W", true, self.chrome.find_word))
            .child(
                icon_button("find-results", Icon::List, &theme, Tone::Plain, true).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.chrome.panel = Panel::Results;
                        this.sidebar = true;
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_button("find-previous", Icon::ChevronUp, &theme, Tone::Plain, true).on_click(
                    cx.listener(|this, _, window, cx| this.step_match(false, window, cx)),
                ),
            )
            .child(
                icon_button("find-next", Icon::ChevronDown, &theme, Tone::Plain, true)
                    .on_click(cx.listener(|this, _, window, cx| this.step_match(true, window, cx))),
            )
            .child(
                icon_button("find-close", Icon::Close, &theme, Tone::Plain, true)
                    .on_click(cx.listener(|this, _, _, cx| this.close_find(cx))),
            )
    }

    fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.chrome.theme;
        let current = self.chrome.tool;
        let tool = |id: &'static str, glyph: Icon, value: Tool| {
            icon_button(
                id,
                glyph,
                &theme,
                if current == value {
                    Tone::Active
                } else {
                    Tone::Plain
                },
                true,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if value == Tool::Stamp {
                    this.chrome.tool = value;
                    this.set_overlay(Overlay::Stamps, cx);
                } else if matches!(
                    value,
                    Tool::Select
                        | Tool::Draw
                        | Tool::Shape
                        | Tool::Text
                        | Tool::Check
                        | Tool::Cross
                        | Tool::Oval
                        | Tool::Date
                ) || value.markup().is_some()
                {
                    this.chrome.overlay = Overlay::None;
                    this.choose_tool(value, cx);
                } else {
                    this.chrome.tool = value;
                    this.chrome.overlay = Overlay::None;
                    this.unavailable(value.name(), cx);
                }
            }))
        };
        let swatches = (0..Marker::ALL.len()).map(|index| {
            let selected = self.chrome.marker == index;
            let hover = theme.hover;
            clickable(("marker", index))
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS))
                .when(selected, |swatch| swatch.bg(theme.hover))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chrome.marker = index;
                    cx.notify();
                }))
                .child(
                    div()
                        .size(px(16.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(selected, |ring| {
                            ring.border_1().border_color(Marker::color(index))
                        })
                        .child(dot(Marker::color(index), 12.0)),
                )
        });
        floating(&theme)
            .id("annotation-tools")
            .occlude()
            .p(px(4.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(tool("tool-select", Icon::Cursor, Tool::Select))
            .child(tool("tool-highlight", Icon::Highlight, Tool::Highlight))
            .children(swatches)
            .child(separator(&theme))
            .child(tool("tool-underline", Icon::Underline, Tool::Underline))
            .child(tool("tool-strike", Icon::Strike, Tool::Strike))
            .child(tool("tool-note", Icon::Note, Tool::Note))
            .child(tool("tool-draw", Icon::Draw, Tool::Draw))
            .child(tool("tool-shape", Icon::Rect, Tool::Shape))
            .child(tool("tool-text", Icon::Text, Tool::Text))
            .child(tool(
                "tool-mark",
                match self.chrome.mark_kind {
                    Tool::Cross => Icon::Close,
                    Tool::Oval => Icon::Rect,
                    _ => Icon::Check,
                },
                self.chrome.mark_kind,
            ))
            .child(
                icon_button(
                    "tool-mark-more",
                    Icon::ChevronDown,
                    &theme,
                    if self.chrome.overlay == Overlay::Marks {
                        Tone::Active
                    } else {
                        Tone::Plain
                    },
                    true,
                )
                .w(px(20.0))
                .min_w(px(20.0))
                .px(px(2.0))
                .on_click(cx.listener(|this, _, _, cx| this.set_overlay(Overlay::Marks, cx))),
            )
            .child(
                icon_button(
                    "tool-date",
                    Icon::Note,
                    &theme,
                    if current == Tool::Date {
                        Tone::Active
                    } else {
                        Tone::Plain
                    },
                    true,
                )
                .child("Date")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.chrome.overlay = Overlay::None;
                    this.choose_tool(Tool::Date, cx);
                })),
            )
            .child(tool("tool-stamp", Icon::Stamp, Tool::Stamp))
            .child(
                icon_button(
                    "tool-sign",
                    Icon::Sign,
                    &theme,
                    if matches!(self.chrome.overlay, Overlay::Sign | Overlay::SignMenu) {
                        Tone::Active
                    } else {
                        Tone::Plain
                    },
                    true,
                )
                .child("Sign")
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.signing.saved.is_empty() {
                        this.set_overlay(Overlay::Sign, cx);
                    } else {
                        this.set_overlay(Overlay::SignMenu, cx);
                    }
                })),
            )
            .child(separator(&theme))
            .child(
                icon_button("undo", Icon::Undo, &theme, Tone::Plain, true)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Undo), cx)),
            )
            .child(
                icon_button("redo", Icon::Redo, &theme, Tone::Plain, true)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Redo), cx)),
            )
            .child(
                icon_button("annotate-done", Icon::Check, &theme, Tone::Plain, true)
                    .child("Done")
                    .on_click(
                        cx.listener(|this, _, window, cx| {
                            this.set_mode(Mode::Annotate, window, cx)
                        }),
                    ),
            )
    }

    fn marks_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.chrome.theme;
        let items = [
            ("mark-check", Icon::Check, "Checkmark", Tool::Check),
            ("mark-cross", Icon::Close, "Cross", Tool::Cross),
            ("mark-oval", Icon::Rect, "Circle option", Tool::Oval),
        ];
        floating(&theme)
            .id("marks-menu")
            .occlude()
            .w(px(184.0))
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(items.into_iter().map(|(id, glyph, title, kind)| {
                let hover = theme.hover;
                let selected = self.chrome.mark_kind == kind;
                clickable(id)
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(RADIUS))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.5))
                    .text_color(if selected {
                        theme.accent_strong
                    } else {
                        theme.ink
                    })
                    .when(selected, |row| row.bg(theme.accent_soft))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.chrome.mark_kind = kind;
                        this.chrome.overlay = Overlay::None;
                        this.choose_tool(kind, cx);
                    }))
                    .child(icon(glyph, theme.muted))
                    .child(title)
            }))
    }

    fn sign_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.chrome.theme;
        let hover = theme.hover;
        floating(&theme)
            .id("sign-menu")
            .occlude()
            .w(px(268.0))
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(self.signing.saved.iter().enumerate().map(|(index, saved)| {
                let title = saved.typed.clone().unwrap_or_else(|| saved.label.clone());
                clickable(("saved-sig", index))
                    .h(px(36.0))
                    .px(px(8.0))
                    .rounded(px(RADIUS))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.place_saved_signature(index, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon(Icon::Sign, theme.accent_strong))
                            .child(div().text_size(px(13.0)).text_color(theme.ink).child(title)),
                    )
                    .child(
                        icon_button(
                            ("delete-saved-sig", index),
                            Icon::Close,
                            &theme,
                            Tone::Plain,
                            true,
                        )
                        .w(px(22.0))
                        .min_w(px(22.0))
                        .h(px(22.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_saved_signature(index, cx);
                        })),
                    )
            }))
            .child(div().h(px(1.0)).my(px(2.0)).bg(theme.hairline))
            .child(
                clickable("new-saved-sig")
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(RADIUS))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.5))
                    .text_color(theme.ink)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chrome.overlay = Overlay::Sign;
                        cx.notify();
                    }))
                    .child(icon(Icon::Plus, theme.muted))
                    .child("New signature or initials..."),
            )
    }

    fn stamps(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.chrome.theme;
        let stamps: [(&str, u32); 6] = [
            ("APPROVED", 0x1f883d),
            ("REJECTED", 0xcf222e),
            ("DRAFT", 0x5b6168),
            ("CONFIDENTIAL", 0xcf222e),
            ("REVIEWED", 0x1c3d8f),
            ("CUSTOM", 0x5b6168),
        ];
        floating(&theme)
            .id("stamps-menu")
            .occlude()
            .w(px(260.0))
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(label(&theme, "Stamps").px(px(4.0)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.0))
                    .children(stamps.into_iter().map(|(text, stamp_colour)| {
                        let color: Hsla = gpui::rgb(stamp_colour).into();
                        let accent = theme.accent;
                        clickable(text)
                            .w(px(118.0))
                            .h(px(44.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS))
                            .bg(gpui::white())
                            .border_2()
                            .border_color(gpui::white())
                            .cursor_pointer()
                            .hover(move |style| style.border_color(accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.chrome.overlay = Overlay::None;
                                if text == "CUSTOM" {
                                    this.unavailable("Custom stamps", cx)
                                } else {
                                    this.place_stamp(text, stamp_colour, cx)
                                }
                            }))
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .border_2()
                                    .border_color(color)
                                    .rounded(px(3.0))
                                    .text_color(color)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .child(text),
                            )
                    })),
            )
    }

    fn selection_popover(&self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_selection()
            || self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.dragging)
            || self.chrome.mode == Mode::Organize
            || self.chrome.overlay.is_modal()
        {
            return None;
        }
        let Some(Ok(text)) = &self.text else {
            return None;
        };
        let selection = self.selection.as_ref()?;
        let page = self.tabs.current()?.page;
        let first = text
            .glyphs
            .get(selection.on_page(page, text.glyphs.len()))?
            .iter()
            .find_map(|glyph| glyph.bounds)?;
        let bounds = self.page_bounds.get();
        if bounds.size.width <= px(0.0) {
            return None;
        }
        let position = point(
            bounds.origin.x + bounds.size.width * first.left,
            bounds.origin.y + bounds.size.height * first.top - px(8.0),
        );
        let theme = self.chrome.theme;
        let copied = self.copied;
        let swatches = (0..Marker::ALL.len()).map(|index| {
            let hover = theme.hover;
            clickable(("quick-highlight", index))
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.mark_selection(MarkupKind::Highlight, index, cx)
                }))
                .child(dot(Marker::color(index), 12.0))
        });
        let bar = floating(&theme)
            .id("selection-bar")
            .occlude()
            .p(px(4.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .children(swatches)
            .child(separator(&theme))
            .child(
                icon_button(
                    "quick-underline",
                    Icon::Underline,
                    &theme,
                    Tone::Plain,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.mark_selection(MarkupKind::Underline, this.chrome.marker, cx)
                })),
            )
            .child(
                icon_button("quick-note", Icon::Note, &theme, Tone::Plain, true)
                    .on_click(cx.listener(|this, _, _, cx| this.note_selection(cx))),
            )
            .child(
                icon_button("quick-lookup", Icon::Lookup, &theme, Tone::Plain, true)
                    .on_click(cx.listener(|this, _, _, cx| this.look_up(cx))),
            )
            .child(separator(&theme))
            .child(
                icon_button(
                    "quick-copy",
                    if copied { Icon::Check } else { Icon::Copy },
                    &theme,
                    Tone::Plain,
                    true,
                )
                .child(if copied { "Copied" } else { "Copy" })
                .on_click(|_, window, cx| window.dispatch_action(Box::new(CopyText), cx)),
            );
        Some(
            deferred(
                anchored()
                    .position(position)
                    .anchor(Corner::BottomLeft)
                    .snap_to_window()
                    .child(bar),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn toast_element(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.chrome.theme;
        if self.chrome.toast.is_none()
            && let Some(notice) = &self.notice
        {
            return Some(
                floating(&theme)
                    .id("notice")
                    .occlude()
                    .max_w(px(420.0))
                    .py(px(8.0))
                    .pl(px(12.0))
                    .pr(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(status(&theme, Status::Warn, "Notice"))
                    .child(div().flex_1().text_color(theme.ink).child(notice.clone()))
                    .child(
                        icon_button("dismiss-notice", Icon::Close, &theme, Tone::Plain, true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        let toast = self.chrome.toast.as_ref()?;
        Some(
            floating(&theme)
                .id("toast")
                .occlude()
                .max_w(px(420.0))
                .py(px(10.0))
                .px(px(12.0))
                .flex()
                .items_start()
                .gap(px(10.0))
                .child(status(&theme, toast.status, "Note"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(div().text_color(theme.ink).child(toast.title.clone()))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(toast.message.clone()),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(in crate::reader) fn set_zoom(
        &mut self,
        zoom: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.current_mut() {
            tab.zoom = zoom.map(|zoom| zoom.clamp(25, 400));
        }
        self.request(window);
        cx.notify();
    }
}
