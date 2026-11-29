//! The library: rubrics, prompts, and providers shared by every assignment.
//!
//! Each item is edited as text (rubric TOML, prompt Markdown, provider TOML)
//! with live validation next to it, so mistakes show while typing and Save
//! stays disabled until the item is valid.

use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    forms::{Input, InputEvent, TextInput},
    layout::Page,
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
    px,
};
use tata_core::{provider::Provider, rubric::Rubric, workspace::LibraryKind};
use tata_service::Service;

use crate::{
    state::AppState,
    views::{layout::Width, rubric_editor::RubricEditor},
};

const NEW_RUBRIC: &str = "# One [[criterion]] table per thing you grade.\n\
[[criterion]]\nname = \"First criterion\"\ndesc = \"What a correct answer does.\"\n\
pts = 50\nrating = \"ternary\"      # binary | ternary | likert\ngrading = \"standard\"   # standard | strict | round up | half up | custom\n\n\
[[criterion]]\nname = \"Second criterion\"\ndesc = \"What a correct answer does.\"\npts = 50\nrating = \"ternary\"\n";
const NEW_PROMPT: &str =
    "# Grading instructions\n\nDescribe how to grade and how to word feedback.\n";
const NEW_PROVIDER: &str = "# Any OpenAI-compatible server.\nbase_url = \"https://api.example.com/v1\"\n\
model = \"model-name\"\nmode = \"tool_call\"        # tool_call | json_schema | json\n\
temperature = 0.0\n# The API key goes in Setup (stored in the system keyring).\n";

pub struct LibraryView {
    state: Entity<AppState>,
    kind: LibraryKind,
    /// Item being edited (its library name).
    open: Option<String>,
    editor: Option<Entity<TextInput>>,
    /// Text as last saved, to show unsaved changes.
    saved: String,
    message: Option<(bool, String)>,
    /// Rubric to open on first render (from the command line).
    pub initial: Option<String>,
    /// The open rubric as one card per criterion.
    cards: Option<Entity<RubricEditor>>,
    /// Editing the cards (`true`) or the TOML text.
    cards_on: bool,
    /// The rubric as last saved, to tell edits from reformatting.
    saved_rubric: Option<Rubric>,
}

impl LibraryView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            kind: LibraryKind::Rubric,
            open: None,
            editor: None,
            saved: String::new(),
            message: None,
            initial: None,
            cards: None,
            cards_on: false,
            saved_rubric: None,
        }
    }

    fn make_cards(&mut self, rubric: &Rubric, window: &mut Window, cx: &mut Context<Self>) {
        let cards = cx.new(|cx| RubricEditor::new(rubric, window, cx));
        cx.observe(&cards, |_, _, cx| cx.notify()).detach();
        self.cards = Some(cards);
        self.cards_on = true;
    }

    /// Switches between the cards and the TOML text, carrying the edits.
    fn show_cards(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on == self.cards_on {
            return;
        }
        if on {
            match self.text(cx).parse::<Rubric>() {
                Ok(rubric) => self.make_cards(&rubric, window, cx),
                Err(e) => {
                    self.message = Some((false, format!("Fix the TOML first: {e}")));
                }
            }
        } else {
            let toml = self.text(cx);
            if let Some(editor) = &self.editor {
                editor.update(cx, |e, cx| e.set_text(toml, cx));
            }
            self.cards_on = false;
        }
        cx.notify();
    }

    /// Whether the open item differs from what is saved. Rubrics compare by
    /// content, so switching views or reformatting is not an edit.
    fn dirty(&self, text: &str) -> bool {
        if self.kind == LibraryKind::Rubric {
            text.parse::<Rubric>().ok() != self.saved_rubric || self.saved_rubric.is_none()
        } else {
            text != self.saved
        }
    }

    fn service(&self, cx: &App) -> Option<Service> {
        self.state.read(cx).service.clone()
    }

    fn names(&self, cx: &App) -> Vec<String> {
        self.service(cx)
            .and_then(|s| s.pipeline().workspace.library_names(self.kind).ok())
            .unwrap_or_default()
    }

    fn open_item(&mut self, name: &str, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).multi_line(24, 40);
            input.set_text(text.clone(), cx);
            input
        });
        cx.subscribe(&editor, |_, _, event: &InputEvent, cx| {
            if *event == InputEvent::Changed {
                cx.notify();
            }
        })
        .detach();
        self.editor = Some(editor);
        self.open = Some(name.to_owned());
        self.cards = None;
        self.cards_on = false;
        self.saved_rubric = None;
        if self.kind == LibraryKind::Rubric
            && let Ok(rubric) = text.parse::<Rubric>()
        {
            self.make_cards(&rubric, window, cx);
            self.saved_rubric = Some(rubric);
        }
        self.saved = text;
        self.message = None;
        cx.notify();
    }

    fn load(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.service(cx) else {
            return;
        };
        let path = service.pipeline().workspace.library_path(self.kind, name);
        let text = std::fs::read_to_string(path).unwrap_or_default();
        self.open_item(name, text, window, cx);
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names = self.names(cx);
        let base = match self.kind {
            LibraryKind::Rubric => "new-rubric",
            LibraryKind::Prompt => "new-prompt",
            LibraryKind::Provider => "new-provider",
        };
        let mut n = 1;
        let name = loop {
            let candidate = if n == 1 {
                base.to_owned()
            } else {
                format!("{base}-{n}")
            };
            if !names.contains(&candidate) {
                break candidate;
            }
            n += 1;
        };
        let template = match self.kind {
            LibraryKind::Rubric => NEW_RUBRIC,
            LibraryKind::Prompt => NEW_PROMPT,
            LibraryKind::Provider => NEW_PROVIDER,
        };
        self.open_item(&name, template.to_owned(), window, cx);
        // Unsaved until Save.
        self.saved = String::new();
        self.saved_rubric = None;
    }

    fn text(&self, cx: &App) -> String {
        if self.cards_on
            && let Some(cards) = &self.cards
        {
            return cards.read(cx).rubric(cx).to_toml();
        }
        self.editor
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).text().to_owned())
    }

    /// Problems with the current text (empty = valid).
    fn problems(&self, text: &str) -> Vec<String> {
        match self.kind {
            LibraryKind::Rubric => Service::validate_rubric(text),
            LibraryKind::Prompt => {
                if text.trim().is_empty() {
                    vec!["the prompt is empty".to_owned()]
                } else {
                    Vec::new()
                }
            }
            LibraryKind::Provider => match toml::from_str::<Provider>(text) {
                Ok(p) => p.problems(),
                Err(e) => vec![e.message().to_owned()],
            },
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (Some(service), Some(name)) = (self.service(cx), self.open.clone()) else {
            return;
        };
        let text = self.text(cx);
        let result = match self.kind {
            LibraryKind::Rubric => service
                .save_rubric(&name, &text)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            LibraryKind::Prompt | LibraryKind::Provider => {
                let path = service.pipeline().workspace.library_path(self.kind, &name);
                std::fs::write(&path, &text).map_err(|e| e.to_string())
            }
        };
        self.message = Some(match result {
            Ok(()) => {
                self.saved_rubric = text.parse().ok();
                self.saved.clone_from(&text);
                (true, format!("Saved '{name}'."))
            }
            Err(e) => (false, e),
        });
        self.state.update(cx, |s, cx| {
            s.revision += 1;
            cx.notify();
        });
    }
}

impl Render for LibraryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(name) = self.initial.take() {
            self.load(&name, window, cx);
        }
        let width = Width::of(window);
        let theme = cx.theme();
        let mut kinds = div().flex().gap_1();
        for (kind, label, icon) in [
            (LibraryKind::Rubric, "Rubrics", IconName::List),
            (LibraryKind::Prompt, "Prompts", IconName::FileText),
            (LibraryKind::Provider, "Models", IconName::Bot),
        ] {
            kinds = kinds.child(
                Button::new(SharedString::from(format!("kind-{label}")), label)
                    .icon(icon)
                    .size(ControlSize::Sm)
                    .variant(if kind == self.kind {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.kind = kind;
                        view.open = None;
                        view.editor = None;
                        view.message = None;
                        cx.notify();
                    })),
            );
        }

        let mut list = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .flex_none()
            .w(px(if width == Width::Compact { 160. } else { 220. }));
        for name in self.names(cx) {
            let selected = self.open.as_deref() == Some(name.as_str());
            let pick = name.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("item-{name}")))
                    .px_2()
                    .py_1()
                    .rounded(theme.radius(Radius::Md))
                    .cursor_pointer()
                    .text_size(theme.text_size(TextSize::Sm))
                    .when(selected, |d| d.bg(theme.colors.selection))
                    .when(!selected, |d| d.hover(|s| s.bg(theme.colors.hover)))
                    .on_click(cx.listener(move |view, _, window, cx| view.load(&pick, window, cx)))
                    .child(name),
            );
        }
        list = list.child(
            Button::new("library-new", "New")
                .icon(IconName::Plus)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(cx.listener(|view, _, window, cx| view.create(window, cx))),
        );

        let editor = match (&self.editor, &self.open) {
            (Some(editor), Some(name)) => {
                let text = self.text(cx);
                let problems = self.problems(&text);
                let dirty = self.dirty(&text);
                let cards = self.cards.clone().filter(|_| self.cards_on);
                // Beside the editor when wide; under it otherwise.
                let mut side = div().flex().flex_col().gap_2().map(|d| {
                    if width == Width::Wide {
                        d.w(px(380.)).flex_none()
                    } else {
                        d.w_full()
                    }
                });
                if self.kind == LibraryKind::Rubric
                    && cards.is_none()
                    && problems.is_empty()
                    && let Ok(rubric) = text.parse::<tata_core::rubric::Rubric>()
                {
                    side = side.child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(theme.text_size(TextSize::Sm))
                            .child(format!(
                                "{} criteria · {} pts",
                                rubric.criteria.len(),
                                tata_core::rubric::fmt_pts(rubric.max_points())
                            )),
                    );
                    for c in &rubric.criteria {
                        side = side.child(Caption::new(format!(
                            "{} — {} pts, {} / {}",
                            c.name,
                            tata_core::rubric::fmt_pts(c.pts),
                            c.rating,
                            c.grading
                        )));
                    }
                }
                for p in &problems {
                    side = side.child(
                        div()
                            .text_size(theme.text_size(TextSize::Sm))
                            .text_color(theme.colors.danger)
                            .child(p.clone()),
                    );
                }
                if let Some((ok, msg)) = &self.message {
                    side = side.child(Badge::new(msg.clone()).tone(if *ok {
                        Tone::Success
                    } else {
                        Tone::Danger
                    }));
                }
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                            .when(self.kind == LibraryKind::Rubric, |d| {
                                let on = self.cards_on;
                                d.child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .child(
                                            Button::new("view-cards", "Cards")
                                                .icon(IconName::List)
                                                .size(ControlSize::Sm)
                                                .variant(if on {
                                                    ButtonVariant::Secondary
                                                } else {
                                                    ButtonVariant::Ghost
                                                })
                                                .on_click(cx.listener(|v, _, window, cx| {
                                                    v.show_cards(true, window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("view-toml", "TOML")
                                                .icon(IconName::FileCode)
                                                .size(ControlSize::Sm)
                                                .variant(if on {
                                                    ButtonVariant::Ghost
                                                } else {
                                                    ButtonVariant::Secondary
                                                })
                                                .on_click(cx.listener(|v, _, window, cx| {
                                                    v.show_cards(false, window, cx);
                                                })),
                                        ),
                                )
                            })
                            .when(dirty, |d| {
                                d.child(Badge::new("unsaved").tone(Tone::Warning))
                            })
                            .when(problems.is_empty(), |d| {
                                d.child(Badge::new("valid").tone(Tone::Success))
                            })
                            .child(
                                Button::new("library-save", "Save")
                                    .icon(IconName::Save)
                                    .variant(ButtonVariant::Primary)
                                    .size(ControlSize::Sm)
                                    .disabled(!problems.is_empty() || !dirty)
                                    .on_click(cx.listener(|view, _, _, cx| view.save(cx))),
                            ),
                    )
                    .map(|d| match cards {
                        Some(cards) => d.child(div().max_w(px(960.)).child(cards)).child(side),
                        None => d.child(
                            div()
                                .flex()
                                .when(width != Width::Wide, gpui_kit::Styled::flex_col)
                                .gap_4()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(240.))
                                        .font_family("JetBrains Mono")
                                        .child(Input::new(editor)),
                                )
                                .child(side),
                        ),
                    })
                    .into_any_element()
            }
            _ => Caption::new("Pick an item on the left, or create a new one.").into_any_element(),
        };

        div()
            .id("library-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                Page::new("Library")
                    .subtitle("Rubrics, prompts, and models shared by every assignment")
                    .child(kinds)
                    .child(div().flex().gap_6().child(list).child(editor)),
            )
    }
}
