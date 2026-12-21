//! The library: rubrics and grading prompts shared by every assignment.
//! (Models are managed in Settings.)
//!
//! Rubrics are edited as cards, one per criterion; prompts are plain
//! Markdown. Nothing is edited as a configuration file: a rubric file that
//! cannot be read is explained, with a way to start over.

use ely_core::{
    buttons::{Button, ButtonVariant, ConfirmButton, ConfirmMode},
    data_display::{Badge, Tone},
    forms::{Input, InputEvent, TextInput},
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use tata_core::{
    rubric::{Criterion, Grading, RatingScale, Rubric},
    workspace::LibraryKind,
};
use tata_service::Service;

use crate::{
    state::AppState,
    views::{
        layout::Width,
        rubric_editor::RubricEditor,
        widgets::{Page, Pressable},
    },
};

const NEW_PROMPT: &str =
    "# Grading instructions\n\nDescribe how to grade and how to word feedback.\n";

/// The starting point for a new rubric.
fn starter_rubric() -> Rubric {
    let criterion = |name: &str| Criterion {
        name: name.to_owned(),
        desc: "What a correct answer does, and what a partial one misses.".to_owned(),
        pts: 50.0,
        rating: RatingScale::Ternary,
        grading: Grading::Standard,
        custom_scale: None,
        levels: Vec::new(),
        question: None,
        each: None,
    };
    Rubric {
        criteria: vec![criterion("First criterion"), criterion("Second criterion")],
    }
}

/// What is open.
enum Open {
    Rubric {
        cards: Entity<RubricEditor>,
        /// As last saved (`None` for a new rubric).
        saved: Option<Rubric>,
    },
    /// A rubric file that cannot be read.
    Broken(String),
    Prompt {
        text: Entity<TextInput>,
        saved: Option<String>,
    },
}

/// What to do once unsaved edits are dealt with.
enum Next {
    Load(String),
    New,
    Show(LibraryKind),
}

pub struct LibraryView {
    state: Entity<AppState>,
    kind: LibraryKind,
    /// Library name of the open item, and what it is.
    open: Option<(String, Open)>,
    message: Option<(bool, String)>,
    /// Waits for the TA to save or discard unsaved edits.
    next: Option<Next>,
    /// The open item's name, editable to rename it.
    name_field: Option<Entity<TextInput>>,
    /// Rubric to open on first render (from the command line).
    pub initial: Option<String>,
}

impl LibraryView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            kind: LibraryKind::Rubric,
            open: None,
            message: None,
            next: None,
            name_field: None,
            initial: None,
        }
    }

    /// Does `next`, or asks first when it would lose unsaved edits.
    fn go(&mut self, next: Next, window: &mut Window, cx: &mut Context<Self>) {
        let stays = match &next {
            Next::Load(name) => self.open.as_ref().is_some_and(|(open, _)| open == name),
            Next::Show(kind) => *kind == self.kind,
            Next::New => false,
        };
        let dirty = self.status(cx).is_some_and(|(_, _, dirty)| dirty);
        if dirty {
            self.next = (!stays).then_some(next);
            cx.notify();
        } else {
            self.proceed(next, window, cx);
        }
    }

    fn proceed(&mut self, next: Next, window: &mut Window, cx: &mut Context<Self>) {
        self.next = None;
        match next {
            Next::Load(name) => self.load(&name, window, cx),
            Next::New => self.create(window, cx),
            Next::Show(kind) => {
                self.kind = kind;
                self.open = None;
                self.message = None;
                cx.notify();
            }
        }
    }

    /// Asks what to do with unsaved edits.
    fn unsaved(&self, savable: bool, cx: &Context<Self>) -> Option<AnyElement> {
        self.next.as_ref()?;
        let (name, _) = self.open.as_ref()?;
        let theme = cx.theme();
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .p_3()
                .rounded(theme.radius(Radius::Lg))
                .bg(theme.colors.warning_subtle)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(200.))
                        .text_size(theme.text_size(TextSize::Sm))
                        .child(format!("'{name}' has changes that are not saved.")),
                )
                .child(
                    Button::new("unsaved-save", "Save and continue")
                        .icon(IconName::Save)
                        .variant(ButtonVariant::Primary)
                        .size(ControlSize::Sm)
                        .disabled(!savable)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.save(cx);
                            // A save that failed says why, and stays.
                            let dirty = view.status(cx).is_some_and(|(_, _, dirty)| dirty);
                            if let Some(next) = view.next.take().filter(|_| !dirty) {
                                view.proceed(next, window, cx);
                            }
                        })),
                )
                .child(
                    Button::new("unsaved-discard", "Discard")
                        .icon(IconName::Undo2)
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Sm)
                        .on_click(cx.listener(|view, _, window, cx| {
                            if let Some(next) = view.next.take() {
                                view.proceed(next, window, cx);
                            }
                        })),
                )
                .child(
                    Button::new("unsaved-keep", "Keep editing")
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Sm)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.next = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// Shows `name` in the name field (made on first use).
    fn show_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.name_field.get_or_insert_with(|| {
            let field = cx.new(|cx| TextInput::new(window, cx));
            cx.subscribe(&field, |view: &mut Self, field, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Submit | InputEvent::Blur) {
                    let text = field.read(cx).text().trim().to_owned();
                    view.rename_to(&text, cx);
                }
            })
            .detach();
            field
        });
        let name = name.to_owned();
        field.update(cx, |f, cx| f.set_text(name, cx));
    }

    /// Renames the open item: on disk (with every setting that uses it)
    /// when saved, else just the name it will be saved under.
    fn rename_to(&mut self, to: &str, cx: &mut Context<Self>) {
        let Some((from, open)) = &self.open else {
            return;
        };
        let (from, saved) = (from.clone(), on_disk(open));
        if to.is_empty() || to == from {
            if let Some(f) = &self.name_field {
                f.update(cx, |f, cx| f.set_text(from, cx));
            }
            return;
        }
        let result = if saved {
            self.service(cx).map_or(Ok(()), |s| {
                s.rename_library_item(self.kind, &from, to)
                    .map_err(|e| e.to_string())
            })
        } else {
            Ok(())
        };
        match result {
            Ok(()) => {
                if let Some((name, _)) = &mut self.open {
                    to.clone_into(name);
                }
                self.message = Some((true, format!("Renamed to '{to}'.")));
                self.state.update(cx, |s, cx| {
                    s.revision += 1;
                    cx.notify();
                });
            }
            Err(e) => {
                self.message = Some((false, e));
                if let Some(f) = &self.name_field {
                    f.update(cx, |f, cx| f.set_text(from, cx));
                }
            }
        }
        cx.notify();
    }

    /// Deletes the open item (refused while an assignment uses it).
    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some((name, open)) = &self.open else {
            return;
        };
        let result = if on_disk(open) {
            self.service(cx).map_or(Ok(()), |s| {
                s.delete_library_item(self.kind, name)
                    .map_err(|e| e.to_string())
            })
        } else {
            Ok(())
        };
        match result {
            Ok(()) => {
                self.open = None;
                self.next = None;
                self.message = None;
                self.state.update(cx, |s, cx| {
                    s.revision += 1;
                    cx.notify();
                });
            }
            Err(e) => self.message = Some((false, e)),
        }
        cx.notify();
    }

    fn service(&self, cx: &App) -> Option<Service> {
        self.state.read(cx).service.clone()
    }

    fn names(&self, cx: &App) -> Vec<String> {
        let mut names = self
            .service(cx)
            .and_then(|s| s.pipeline().workspace.library_names(self.kind).ok())
            .unwrap_or_default();
        names.sort_by_cached_key(|n| crate::state::natural_key(n));
        names
    }

    fn rubric_cards(
        rubric: &Rubric,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RubricEditor> {
        let cards = cx.new(|cx| RubricEditor::new(rubric, window, cx));
        cx.observe(&cards, |_, _, cx| cx.notify()).detach();
        cards
    }

    fn prompt_text(text: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextInput> {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).multi_line(16, 40);
            input.set_text(text.to_owned(), cx);
            input
        });
        cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if *event == InputEvent::Changed {
                cx.notify();
            }
        })
        .detach();
        input
    }

    fn load(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.service(cx) else {
            return;
        };
        let text =
            std::fs::read_to_string(service.pipeline().workspace.library_path(self.kind, name))
                .unwrap_or_default();
        let open = match self.kind {
            LibraryKind::Rubric => match text.parse::<Rubric>() {
                Ok(rubric) => Open::Rubric {
                    cards: Self::rubric_cards(&rubric, window, cx),
                    saved: Some(rubric),
                },
                Err(e) => Open::Broken(e.to_string()),
            },
            _ => Open::Prompt {
                text: Self::prompt_text(&text, window, cx),
                saved: Some(text),
            },
        };
        self.open = Some((name.to_owned(), open));
        self.message = None;
        self.show_name(name, window, cx);
        cx.notify();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names = self.names(cx);
        let base = if self.kind == LibraryKind::Rubric {
            "new-rubric"
        } else {
            "new-prompt"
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
        self.start_over(&name, window, cx);
    }

    /// A fresh item under `name` (unsaved until Save).
    fn start_over(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let open = if self.kind == LibraryKind::Rubric {
            Open::Rubric {
                cards: Self::rubric_cards(&starter_rubric(), window, cx),
                saved: None,
            }
        } else {
            Open::Prompt {
                text: Self::prompt_text(NEW_PROMPT, window, cx),
                saved: None,
            }
        };
        self.open = Some((name.to_owned(), open));
        self.message = None;
        self.show_name(name, window, cx);
        cx.notify();
    }

    /// The open item's file text, problems, and whether it differs from the
    /// saved one. Rubrics compare by content, so reformatting is no edit.
    fn status(&self, cx: &App) -> Option<(String, Vec<String>, bool)> {
        let (_, open) = self.open.as_ref()?;
        Some(match open {
            Open::Rubric { cards, saved } => {
                let rubric = cards.read(cx).rubric(cx);
                let toml = rubric.to_toml();
                let problems = Service::validate_rubric(&toml);
                let dirty = saved.as_ref() != Some(&rubric);
                (toml, problems, dirty)
            }
            Open::Prompt { text, saved } => {
                let text = text.read(cx).text().to_owned();
                let problems = if text.trim().is_empty() {
                    vec!["the prompt is empty".to_owned()]
                } else {
                    Vec::new()
                };
                let dirty = saved.as_deref() != Some(text.as_str());
                (text, problems, dirty)
            }
            Open::Broken(_) => return None,
        })
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (Some(service), Some((text, _, _))) = (self.service(cx), self.status(cx)) else {
            return;
        };
        let Some((name, open)) = &mut self.open else {
            return;
        };
        let result = match open {
            Open::Rubric { saved, .. } => service
                .save_rubric(name, &text)
                .map(|_| *saved = text.parse().ok())
                .map_err(|e| e.to_string()),
            Open::Prompt { saved, .. } => {
                let path = service
                    .pipeline()
                    .workspace
                    .library_path(LibraryKind::Prompt, name);
                std::fs::write(&path, &text)
                    .map(|()| *saved = Some(text.clone()))
                    .map_err(|e| e.to_string())
            }
            Open::Broken(_) => return,
        };
        self.message = Some(match result {
            Ok(()) => (true, format!("Saved '{name}'.")),
            Err(e) => (false, e),
        });
        self.state.update(cx, |s, cx| {
            s.revision += 1;
            cx.notify();
        });
    }

    fn body(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some((name, open)) = &self.open else {
            return Caption::new("Pick an item on the left, or create a new one.")
                .into_any_element();
        };
        if let Open::Broken(problem) = open {
            let restart = name.clone();
            return div()
                .flex()
                .flex_col()
                .gap_3()
                .items_start()
                .max_w(px(640.))
                .p_4()
                .rounded(theme.radius(Radius::Lg))
                .bg(theme.colors.warning_subtle)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("'{name}' cannot be opened")))
                .child(Caption::new(format!(
                    "The rubric file has a problem ({problem}), probably from editing it by hand. \
                     Start over to rebuild it here, or fix the file in the workspace's library folder."
                )))
                .child(
                    div().child(
                        Button::new("library-restart", "Start over")
                            .icon(IconName::RefreshCw)
                            .variant(ButtonVariant::Secondary)
                            .size(ControlSize::Sm)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.start_over(&restart, window, cx);
                            })),
                    ),
                )
                .into_any_element();
        }
        let Some((_, problems, dirty)) = self.status(cx) else {
            return div().into_any_element();
        };
        let content: AnyElement = match open {
            Open::Rubric { cards, .. } => div().max_w(px(960.)).child(cards.clone()).into_any_element(),
            Open::Prompt { text, .. } => div()
                .max_w(px(960.))
                .flex()
                .flex_col()
                .gap_2()
                .child(Caption::new(
                    "Plain instructions for the model, in Markdown. Selected prompts are sent in order before every submission.",
                ))
                .child(Input::new(text))
                .into_any_element(),
            Open::Broken(_) => div().into_any_element(),
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .children(
                        self.name_field
                            .as_ref()
                            .map(|f| div().w(px(280.)).child(Input::new(f).size(ControlSize::Sm))),
                    )
                    .when(dirty, |d| {
                        d.child(Badge::new("unsaved").tone(Tone::Warning))
                    })
                    .child(
                        Button::new("library-save", "Save")
                            .icon(IconName::Save)
                            .variant(ButtonVariant::Primary)
                            .size(ControlSize::Sm)
                            .disabled(!problems.is_empty() || !dirty)
                            .on_click(cx.listener(|view, _, _, cx| view.save(cx))),
                    )
                    .child({
                        let this = cx.entity().downgrade();
                        ConfirmButton::new("library-delete", "Delete", ConfirmMode::Twice)
                            .armed_label("Click again to delete")
                            .size(ControlSize::Sm)
                            .on_confirm(move |_, cx| {
                                let _ = this.update(cx, Self::delete);
                            })
                    })
                    .children(self.message.clone().map(|(ok, msg)| {
                        Badge::new(msg).tone(if ok { Tone::Success } else { Tone::Danger })
                    })),
            )
            .children(self.unsaved(problems.is_empty(), cx))
            .children(problems.into_iter().map(|p| {
                div()
                    .text_size(theme.text_size(TextSize::Sm))
                    .text_color(theme.colors.danger)
                    .child(p)
            }))
            .child(content)
            .into_any_element()
    }
}

/// Whether the item exists in the library folder (not a new, unsaved one).
const fn on_disk(open: &Open) -> bool {
    match open {
        Open::Rubric { saved, .. } => saved.is_some(),
        Open::Prompt { saved, .. } => saved.is_some(),
        Open::Broken(_) => true,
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
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.go(Next::Show(kind), window, cx);
                    })),
            );
        }

        let mut list = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .flex_none()
            .w(px(if width == Width::Compact { 160. } else { 220. }));
        let open_name = self.open.as_ref().map(|(n, _)| n.clone());
        for name in self.names(cx) {
            let selected = open_name.as_deref() == Some(name.as_str());
            let pick = name.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("item-{name}")))
                    .pressable(gpui_kit::Role::Button, name.clone(), cx)
                    .aria_selected(selected)
                    .border_1()
                    .border_color(gpui_kit::transparent_black())
                    .px_2()
                    .py_1()
                    .rounded(theme.radius(Radius::Md))
                    .cursor_pointer()
                    .text_size(theme.text_size(TextSize::Sm))
                    .when(selected, |d| d.bg(theme.colors.selection))
                    .when(!selected, |d| d.hover(|s| s.bg(theme.colors.hover)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.go(Next::Load(pick.clone()), window, cx);
                    }))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(if self.kind == LibraryKind::Rubric {
                            IconName::ListChecks
                        } else {
                            IconName::FileText
                        })
                        .size(IconSize::Sm)
                        .color(theme.colors.fg_subtle),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(name)),
            );
        }
        list = list.child(
            Button::new("library-new", "New")
                .icon(IconName::Plus)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(cx.listener(|view, _, window, cx| view.go(Next::New, window, cx))),
        );
        let body = self.body(cx);

        div()
            .id("library-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                Page::new("Library")
                    .subtitle("Rubrics and grading instructions shared by every assignment")
                    .child(kinds)
                    .child(div().flex().gap_6().child(list).child(body)),
            )
    }
}
