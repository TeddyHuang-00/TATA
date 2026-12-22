//! The window frame: course sidebar on the left, the open assignment on the
//! right.

use ely_core::{
    buttons::{Button, ButtonVariant, IconButton},
    feedback::{EmptyState, ToastViewport},
    forms::TextInput,
    layout::{Sidebar, resize_handle},
    overlays::{ConfirmDialog, Dialog, PromptDialog},
    primitives::{FocusScope, Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Mode, Radius, TextSize, Theme},
    typography::Caption,
};
use gpui_kit::{
    AnyElement, App, AppContext, Axis, ClickEvent, Context, EmptyView, Entity, FocusHandle,
    FontWeight, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use tata_pipeline::Stage;

use crate::{
    keys,
    state::{
        AppState, Appearance, AssignmentTab, CourseNode, CourseTab, Density, RenameTarget,
        SettingsSection, UpdateState,
    },
    views::{
        assignment::AssignmentView, course::CourseView, layout::Width, library::LibraryView,
        review::ReviewView, settings::SettingsView, setup::SetupView, widgets::Pressable,
    },
};

/// Dragging the sidebar's edge.
struct SidebarDrag;

pub struct Shell {
    focus: FocusHandle,
    state: Entity<AppState>,
    /// The workspace the views below were made for.
    root: std::path::PathBuf,
    assignment: Entity<AssignmentView>,
    review: Entity<ReviewView>,
    course: Entity<CourseView>,
    library: Entity<LibraryView>,
    settings: Entity<SettingsView>,
    /// Created on first open (it needs the window for its text fields).
    setup: Option<Entity<SetupView>>,
    /// The user's choice to fold (`true`) or unfold the sidebar; `None`
    /// follows the window width.
    sidebar_folded: Option<bool>,
    /// Selection at the last render, to fold the sidebar after a pick on
    /// narrow windows.
    last_selected: Option<(u64, u64)>,
    /// The rename dialog's field, for the target it was opened for.
    rename_field: Option<(RenameTarget, Entity<TextInput>)>,
    /// The sidebar's fold at the last render (for the toggle shortcut).
    folded_now: bool,
    /// The shortcut overlay is open.
    show_keys: bool,
    /// The command palette is open.
    show_palette: bool,
    /// Palette commands run lately, newest first.
    recent_commands: Vec<SharedString>,
}

impl Shell {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |shell: &mut Self, state, cx| {
            let root = state.read(cx).root();
            if shell.root != root {
                // Another workspace: nothing of the last one may linger.
                shell.root = root.to_owned();
                shell.open_views(&state, cx);
            }
            cx.notify();
        })
        .detach();
        // What had the focus may leave the page (a row that was opened);
        // the shortcuts need it to be somewhere.
        cx.on_focus_lost(window, |shell, window, cx| {
            window.focus(&shell.focus, cx);
        })
        .detach();
        let assignment = cx.new(|cx| AssignmentView::new(state.clone(), cx));
        let review = cx.new(|cx| ReviewView::new(state.clone(), cx));
        let course = cx.new(|cx| CourseView::new(state.clone(), cx));
        let settings = cx.new(|cx| SettingsView::new(state.clone(), cx));
        let library = cx.new(|cx| {
            let mut view = LibraryView::new(state.clone(), cx);
            // `tata-gui library/<rubric>` opens that rubric.
            view.initial = std::env::args()
                .nth(1)
                .and_then(|a| a.strip_prefix("library/").map(str::to_owned));
            view
        });
        Self {
            focus: cx.focus_handle(),
            root: state.read(cx).root().to_owned(),
            state,
            assignment,
            review,
            course,
            library,
            settings,
            setup: None,
            sidebar_folded: None,
            last_selected: None,
            rename_field: None,
            folded_now: false,
            show_keys: false,
            show_palette: false,
            recent_commands: Vec::new(),
        }
    }

    /// Makes every page anew.
    fn open_views(&mut self, state: &Entity<AppState>, cx: &mut Context<Self>) {
        self.assignment = cx.new(|cx| AssignmentView::new(state.clone(), cx));
        self.review = cx.new(|cx| ReviewView::new(state.clone(), cx));
        self.course = cx.new(|cx| CourseView::new(state.clone(), cx));
        self.settings = cx.new(|cx| SettingsView::new(state.clone(), cx));
        self.library = cx.new(|cx| LibraryView::new(state.clone(), cx));
        self.setup = None;
    }

    /// Runs `stages` on the open assignment, unless it is running.
    fn run_stages(&self, stages: Vec<Stage>, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            if let Some(a) = s.selected_assignment().cloned()
                && !s.is_running(a.id)
                && s.running_elsewhere(a.id).is_none()
            {
                s.run(&a, stages, cx);
            }
        });
    }

    fn set_tab(&self, tab: AssignmentTab, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            if s.selected.is_some() {
                s.reviewing = None;
                s.set_tab(tab, cx);
            } else if s.course_page.is_some() {
                // A course's tabs, in order.
                let course_tab = match tab {
                    AssignmentTab::Students => Some(CourseTab::Assignments),
                    AssignmentTab::Similarity => Some(CourseTab::Integrity),
                    AssignmentTab::Publish => Some(CourseTab::Settings),
                    AssignmentTab::Questions | AssignmentTab::Settings => None,
                };
                if let Some(t) = course_tab {
                    s.course_tab = t;
                    cx.notify();
                }
            }
        });
    }

    /// Hooks the shortcuts in [`keys`] up to the app.
    fn on_keys(root: gpui_kit::Div, cx: &Context<Self>) -> gpui_kit::Div {
        root.key_context(keys::CONTEXT)
            .on_action(cx.listener(|shell, _: &keys::Back, window, cx| {
                // In a text field, Esc leaves the field, not the page.
                if window
                    .context_stack()
                    .iter()
                    .any(|context| context.contains(keys::FIELD))
                {
                    window.focus(&shell.focus, cx);
                } else if shell.show_keys {
                    shell.show_keys = false;
                    cx.notify();
                } else {
                    shell.state.update(cx, AppState::back);
                }
            }))
            .on_action(cx.listener(|shell, _: &keys::OpenPalette, _, cx| {
                shell.show_palette = !shell.show_palette;
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &keys::ShowShortcuts, _, cx| {
                shell.show_keys = !shell.show_keys;
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &keys::Reload, _, cx| {
                shell.state.update(cx, AppState::reload);
            }))
            .on_action(cx.listener(|shell, _: &keys::Import, _, cx| {
                shell.state.update(cx, |s, cx| s.open_setup(true, cx));
            }))
            .on_action(cx.listener(|shell, _: &keys::OpenSettings, _, cx| {
                shell.state.update(cx, |s, cx| {
                    let section = s.settings.unwrap_or(SettingsSection::Appearance);
                    s.open_settings(section, cx);
                });
            }))
            .on_action(cx.listener(|shell, _: &keys::OpenLibrary, _, cx| {
                shell.state.update(cx, AppState::open_library);
            }))
            .on_action(cx.listener(|shell, _: &keys::Rename, _, cx| {
                shell.state.update(cx, |s, cx| {
                    let target = s.rename_target();
                    if target.is_some() {
                        s.start_rename(target, cx);
                    }
                });
            }))
            .on_action(cx.listener(|shell, _: &keys::NextAssignment, _, cx| {
                shell.state.update(cx, |s, cx| s.step_assignment(true, cx));
            }))
            .on_action(cx.listener(|shell, _: &keys::PreviousAssignment, _, cx| {
                shell.state.update(cx, |s, cx| s.step_assignment(false, cx));
            }))
            .on_action(cx.listener(|shell, _: &keys::ToggleSidebar, _, cx| {
                shell.sidebar_folded = Some(!shell.folded_now);
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &keys::RunAll, _, cx| {
                shell.run_stages(Stage::ALL.to_vec(), cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::Fetch, _, cx| {
                shell.run_stages(vec![Stage::Fetch], cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::Convert, _, cx| {
                shell.run_stages(vec![Stage::Convert], cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::Grade, _, cx| {
                shell.run_stages(vec![Stage::Grade], cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::Score, _, cx| {
                shell.run_stages(vec![Stage::Score], cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::CancelRun, _, cx| {
                shell.state.update(cx, |s, cx| {
                    if let Some(id) = s.selected.map(|(_, a)| a) {
                        s.cancel(id, cx);
                    }
                });
            }))
            .on_action(cx.listener(|shell, _: &keys::StudentsTab, _, cx| {
                shell.set_tab(AssignmentTab::Students, cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::FindStudent, window, cx| {
                let s = shell.state.read(cx);
                if s.selected.is_some() && s.reviewing.is_none() {
                    shell.set_tab(AssignmentTab::Students, cx);
                    shell
                        .assignment
                        .update(cx, |view, cx| view.focus_find(window, cx));
                }
            }))
            .on_action(cx.listener(|shell, _: &keys::SimilarityTab, _, cx| {
                shell.set_tab(AssignmentTab::Similarity, cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::PublishTab, _, cx| {
                shell.set_tab(AssignmentTab::Publish, cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::SettingsTab, _, cx| {
                shell.set_tab(AssignmentTab::Settings, cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::MarkReviewed, _, cx| {
                shell.review.update(cx, ReviewView::toggle_reviewed);
            }))
            .on_action(cx.listener(|shell, _: &keys::NextStudent, _, cx| {
                shell.review.update(cx, |r, cx| r.step(1, cx));
            }))
            .on_action(cx.listener(|shell, _: &keys::PreviousStudent, _, cx| {
                shell.review.update(cx, |r, cx| r.step(-1, cx));
            }))
    }

    /// The `?` overlay listing [`keys::SHORTCUTS`].
    /// The question before a costly or outward action ([`AppState::ask`]).
    fn confirm_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let confirm = self.state.read(cx).confirming.as_ref()?;
        let (yes, no) = (self.state.clone(), self.state.clone());
        Some(
            ConfirmDialog::new(
                "confirm",
                confirm.title.clone(),
                confirm.message.clone(),
                move |_, cx| no.update(cx, |s, cx| s.answer(false, cx)),
            )
            .confirm(confirm.label.clone())
            .on_confirm(move |_, cx| yes.update(cx, |s, cx| s.answer(true, cx)))
            .into_any_element(),
        )
    }

    /// Every command by name (Ctrl+K), for what has no button in sight or a
    /// shortcut not yet learned.
    fn palette(&self, cx: &Context<Self>) -> Option<AnyElement> {
        use ely_core::navigation::{Command, CommandPalette};
        if !self.show_palette {
            return None;
        }
        let this = cx.entity().downgrade();
        let close = this.clone();
        let mut palette = CommandPalette::new("palette", move |_, cx| {
            let _ = close.update(cx, |shell, cx| {
                shell.show_palette = false;
                cx.notify();
            });
        });
        // Only what can run here: assignment commands need one open, review
        // commands a student under review.
        let s = self.state.read(cx);
        let (assignment, reviewing) = (s.selected.is_some(), s.reviewing.is_some());
        let mut groups: Vec<(&str, Vec<Command>)> = Vec::new();
        for &(value, label, keys, group) in keys::COMMANDS {
            if (group == "Assignment" && !assignment) || (group == "Reviewing" && !reviewing) {
                continue;
            }
            let command = Command::new(value, label).keys(keys);
            match groups.iter_mut().find(|(g, _)| *g == group) {
                Some((_, commands)) => commands.push(command),
                None => groups.push((group, vec![command])),
            }
        }
        for (title, commands) in groups {
            palette = palette.group(title, commands);
        }
        let palette =
            palette
                .recent(self.recent_commands.clone())
                .on_run(move |value, window, cx| {
                    let _ = this.update(cx, |shell, cx| {
                        shell.recent_commands.retain(|v| v != value);
                        shell.recent_commands.insert(0, value.clone());
                        shell.recent_commands.truncate(3);
                        shell.show_palette = false;
                        window.focus(&shell.focus, cx);
                        cx.notify();
                    });
                    if let Some(action) = keys::palette_action(value) {
                        window.dispatch_action(action, cx);
                    }
                });
        Some(palette.into_any_element())
    }

    fn shortcuts_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.show_keys {
            return None;
        }
        let theme = cx.theme();
        let mac = cfg!(target_os = "macos");
        let mut body = div().flex().flex_col().gap_4();
        for (group, rows) in keys::SHORTCUTS {
            let mut list = div().flex().flex_col().gap_1();
            for (keys, what) in *rows {
                let keys = if mac {
                    keys.replace("Ctrl+", "⌘")
                } else {
                    (*keys).to_owned()
                };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .text_size(theme.text_size(TextSize::Sm))
                        .child(
                            div().w(px(190.)).flex_none().child(
                                div().flex().child(
                                    div()
                                        .px_1p5()
                                        .rounded(theme.radius(Radius::Sm))
                                        .bg(theme.colors.sunken)
                                        .font_family("JetBrains Mono")
                                        .child(keys),
                                ),
                            ),
                        )
                        .child(div().flex_1().min_w_0().child(*what)),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(*group))
                    .child(list),
            );
        }
        let this = cx.entity().downgrade();
        Some(
            Dialog::new("shortcuts", "Keyboard shortcuts", move |_, cx| {
                let _ = this.update(cx, |shell, cx| {
                    shell.show_keys = false;
                    cx.notify();
                });
            })
            .detail("Letter keys work when no text field is focused.")
            .child(body)
            .into_any_element(),
        )
    }

    /// The rename dialog, while one is open.
    fn rename_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.state.read(cx).renaming;
        let Some(target) = target else {
            self.rename_field = None;
            return None;
        };
        if self.rename_field.as_ref().is_none_or(|(t, _)| *t != target) {
            let name = self.state.read(cx).name_of(target).unwrap_or_default();
            let field = cx.new(|cx| {
                let mut input = TextInput::new(window, cx);
                input.set_text(name, cx);
                input
            });
            self.rename_field = Some((target, field));
        }
        let (_, field) = self.rename_field.as_ref()?;
        let (title, what) = match target {
            RenameTarget::Course(_) => ("Rename course", "course"),
            RenameTarget::Assignment(..) => ("Rename assignment", "assignment"),
        };
        let close = self.state.clone();
        let submit = self.state.clone();
        Some(
            PromptDialog::new("rename", title, field, move |_, cx| {
                close.update(cx, |s, cx| s.start_rename(None, cx));
            })
            .label(format!(
                "The name TATA shows for this {what}. Canvas keeps its own name."
            ))
            .submit("Rename")
            .check(|text| {
                if text.trim().is_empty() {
                    Err("Type a name.".into())
                } else {
                    Ok(())
                }
            })
            .on_submit(move |text, _, cx| {
                let text = text.to_owned();
                submit.update(cx, |s, cx| s.rename(target, &text, cx));
            })
            .into_any_element(),
        )
    }

    pub const fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.state.read(cx).show_setup && self.setup.is_none() {
            let state = self.state.clone();
            self.setup = Some(cx.new(|cx| SetupView::new(state, window, cx)));
        }
        let s = self.state.read(cx);
        let display = (s.appearance, s.density, s.ui_scale);
        apply_display(display, window, cx);
        let compact = Width::of(window) == Width::Compact;
        let selected = self.state.read(cx).selected;
        if selected != self.last_selected {
            self.last_selected = selected;
            if compact {
                self.sidebar_folded = None;
            }
        }
        let folded = self.sidebar_folded.unwrap_or(compact);
        self.folded_now = folded;
        let toggle = cx.listener(move |shell: &mut Self, _: &ClickEvent, _, cx| {
            shell.sidebar_folded = Some(!folded);
            cx.notify();
        });
        let nav = if folded {
            rail(&self.state, Box::new(toggle), cx).into_any_element()
        } else {
            sidebar(&self.state, Box::new(toggle), cx).into_any_element()
        };
        let rename = self.rename_dialog(window, cx);
        let shortcuts = self.shortcuts_dialog(cx);
        let palette = self.palette(cx);
        let confirm = self.confirm_dialog(cx);
        let colors = &cx.theme().colors;
        let state = self.state.read(cx);
        let sidebar_width = state.sidebar_width;
        let content = if let Some(error) = &state.error {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new(
                        "open-error",
                        IconName::OctagonAlert,
                        "Workspace unavailable",
                    )
                    .body(error.clone())
                    .action(error_actions(&self.state)),
                )
                .into_any_element()
        } else if let Some(setup) = self.setup.clone().filter(|_| state.show_setup) {
            setup.into_any_element()
        } else if state.settings.is_some() {
            self.settings.clone().into_any_element()
        } else if state.library_open {
            self.library.clone().into_any_element()
        } else if state.course_page.is_some() && state.selected.is_none() {
            self.course.clone().into_any_element()
        } else if state.selected.is_some() && state.reviewing.is_some() {
            self.review.clone().into_any_element()
        } else if state.selected.is_some() {
            self.assignment.clone().into_any_element()
        } else {
            welcome(&self.state, state.courses.is_empty()).into_any_element()
        };

        let frame = FocusScope::new(&self.focus)
            .root()
            .size_full()
            .flex()
            .bg(colors.bg)
            .text_color(colors.fg)
            .map(|frame| {
                if folded {
                    frame.child(Sidebar::new("courses", true).child(nav))
                } else {
                    // Unfolded, the sidebar's width follows its draggable edge.
                    frame
                        .child(
                            div()
                                .flex_none()
                                .h_full()
                                .w(px(sidebar_width))
                                .overflow_hidden()
                                .bg(colors.bg)
                                .child(nav),
                        )
                        .child(
                            resize_handle("sidebar-edge", Axis::Horizontal, cx)
                                .on_drag(SidebarDrag, |_, _, _, cx| cx.new(|_| EmptyView)),
                        )
                }
            })
            .child(div().flex_1().h_full().min_w_0().child(content))
            .children(rename)
            .children(shortcuts)
            .children(palette)
            .children(confirm)
            .child(ToastViewport::new("toasts", &state.toaster));
        let resize = self.state.clone();
        let save = self.state.clone();
        Self::on_keys(div().size_full(), cx)
            .on_drag_move::<SidebarDrag>(move |event, _, cx| {
                let width = f32::from(event.event.position.x - event.bounds.left());
                resize.update(cx, |s, cx| s.set_widths(Some(width), None, None, false, cx));
            })
            .on_drop::<SidebarDrag>(move |_, _, cx| {
                save.update(cx, |s, cx| s.set_widths(None, None, None, true, cx));
            })
            .child(frame)
    }
}

/// What to do about a workspace that cannot be read.
fn error_actions(state: &Entity<AppState>) -> impl IntoElement + use<> {
    let (retry, folder) = (state.clone(), state.clone());
    div()
        .flex()
        .flex_wrap()
        .justify_center()
        .gap_2()
        .child(
            Button::new("error-retry", "Try again")
                .icon(IconName::RefreshCw)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| retry.update(cx, AppState::retry)),
        )
        .child(
            Button::new("error-folder", "Open folder")
                .icon(IconName::FolderOpen)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let root = folder.read(cx).root().to_owned();
                    cx.open_with_system(&root);
                }),
        )
}

fn welcome(state: &Entity<AppState>, no_courses: bool) -> impl IntoElement + use<> {
    let import = no_courses.then(|| {
        let state = state.clone();
        Button::new("welcome-import", "Import assignments")
            .icon(IconName::Download)
            .variant(ButtonVariant::Primary)
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.open_setup(true, cx)))
    });
    let (title, body) = if no_courses {
        (
            "Welcome to TATA",
            "Import assignments from Canvas to get started. They will appear on the left.",
        )
    } else {
        (
            "Pick an assignment",
            "Choose an assignment on the left to fetch, grade, and review submissions.",
        )
    };
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            EmptyState::new("welcome", IconName::NotebookPen, title)
                .body(body)
                .when_some(import, EmptyState::action),
        )
}

/// Applies the display preferences: theme (following the system's when
/// asked), density, and interface size (gpui's rem size; Ely sizes text,
/// spacing, and controls in rems).
fn apply_display(
    (appearance, density, ui_scale): (Appearance, Density, f32),
    window: &mut Window,
    cx: &mut App,
) {
    let mode = match appearance {
        Appearance::System => Mode::from(window.appearance()),
        Appearance::Light => Mode::Light,
        Appearance::Dark => Mode::Dark,
    };
    if cx.theme().mode() != mode {
        Theme::set_mode(mode, cx);
    }
    let density = density.ely();
    if cx.theme().density != density {
        cx.global_mut::<Theme>().density = density;
        cx.refresh_windows();
    }
    let rem = px(16.0 * ui_scale.clamp(0.5, 2.0));
    if window.rem_size() != rem {
        window.set_rem_size(rem);
        window.refresh();
    }
}

/// The TATA mark (`assets/logo.svg`), drawn at `size` px.
pub fn logo(size: f32) -> impl IntoElement {
    static LOGO: std::sync::LazyLock<std::sync::Arc<gpui_kit::Image>> =
        std::sync::LazyLock::new(|| {
            std::sync::Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Svg,
                include_bytes!("../../../../assets/logo.svg").to_vec(),
            ))
        });
    gpui_kit::img(LOGO.clone()).size(px(size)).flex_none()
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The folded sidebar: unfold, Library, Setup, and a dot for an update.
fn rail(state: &Entity<AppState>, unfold: OnClick, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let library = state.clone();
    let setup = state.clone();
    let update = state.read(cx).update.is_some();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .py_3()
        .child(
            IconButton::new("unfold-sidebar", IconName::PanelLeft)
                .variant(ButtonVariant::Ghost)
                .tooltip("Show courses")
                .on_click(unfold),
        )
        .child(div().flex_1())
        .when(update, |d| {
            d.child(div().size(px(8.)).rounded_full().bg(theme.colors.accent))
        })
        .child(
            IconButton::new("rail-library", IconName::BookOpen)
                .variant(ButtonVariant::Ghost)
                .tooltip("Library")
                .on_click(move |_, _, cx| library.update(cx, AppState::open_library)),
        )
        .child(
            IconButton::new("rail-import", IconName::Download)
                .variant(ButtonVariant::Ghost)
                .tooltip("Import assignments")
                .on_click(move |_, _, cx| setup.update(cx, |s, cx| s.open_setup(true, cx))),
        )
        .child({
            let settings = state.clone();
            IconButton::new("rail-settings", IconName::Settings)
                .variant(ButtonVariant::Ghost)
                .tooltip("Settings")
                .on_click(move |_, _, cx| {
                    settings.update(cx, |s, cx| s.open_settings(SettingsSection::Appearance, cx));
                })
        })
}

fn sidebar(state: &Entity<AppState>, fold: OnClick, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let s = state.read(cx);
    // Header and footer stay put; only the course list scrolls.
    let head = div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_5()
        .pt_4()
        .pb_2()
        .child(logo(28.))
        .child(
            div()
                .flex_1()
                .text_size(theme.text_size(TextSize::Lg))
                .font_weight(FontWeight::SEMIBOLD)
                .child("TATA"),
        )
        .child(
            IconButton::new("fold-sidebar", IconName::ChevronsLeft)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .tooltip("Hide courses")
                .on_click(fold),
        );
    let mut list = div()
        .id("course-list")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap_4()
        .px_3()
        .py_2()
        .overflow_y_scroll();
    for node in &s.courses {
        list = list.child(course_section(state, node, s.selected, cx));
    }
    if s.courses.is_empty() && s.error.is_none() {
        list = list.child(div().px_2().child(Caption::new("No courses yet.")));
    }
    let open = state.clone();
    let library = state.clone();
    let foot = div()
        .flex_none()
        .p_3()
        .border_t_1()
        .border_color(theme.colors.border)
        .flex()
        .flex_col()
        .gap_1()
        .children(
            s.update
                .clone()
                .filter(|u| !matches!(u, UpdateState::Checking | UpdateState::Current))
                .map(|u| update_card(state, u, cx)),
        )
        .child(
            ely_core::buttons::Button::new("open-library", "Library")
                .icon(IconName::BookOpen)
                .variant(ely_core::buttons::ButtonVariant::Ghost)
                .full_width()
                .on_click(move |_, _, cx| library.update(cx, AppState::open_library)),
        )
        .child(
            ely_core::buttons::Button::new("open-setup", "Import assignments")
                .icon(IconName::Download)
                .variant(ely_core::buttons::ButtonVariant::Ghost)
                .full_width()
                .on_click(move |_, _, cx| open.update(cx, |s, cx| s.open_setup(true, cx))),
        )
        .child({
            let settings = state.clone();
            ely_core::buttons::Button::new("open-settings", "Settings")
                .icon(IconName::Settings)
                .variant(ely_core::buttons::ButtonVariant::Ghost)
                .full_width()
                .on_click(move |_, _, cx| {
                    settings.update(cx, |s, cx| s.open_settings(SettingsSection::Appearance, cx));
                })
        });
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(head)
        .child(list)
        .child(foot)
}

fn course_section(
    state: &Entity<AppState>,
    node: &CourseNode,
    selected: Option<(u64, u64)>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let s = state.read(cx);
    let course_id = node.course.id;
    let open_course = state.clone();
    let folded = s.collapsed.contains(&course_id);
    let toggle = state.clone();
    let mut section = div().flex().flex_col().gap_0p5().child(
        div()
            .flex()
            .items_center()
            .gap_1()
            .pb_1()
            .child(
                div()
                    .id(SharedString::from(format!("fold-{course_id}")))
                    .pressable(
                        gpui_kit::Role::Button,
                        format!("Assignments of {}", short_course_name(&node.course.name)),
                        cx,
                    )
                    .aria_expanded(!folded)
                    .border_1()
                    .border_color(gpui_kit::transparent_black())
                    .p_0p5()
                    .rounded(theme.radius(Radius::Sm))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.colors.hover))
                    .on_click(move |_, _, cx| {
                        toggle.update(cx, |st, cx| st.toggle_course(course_id, cx));
                    })
                    .child(
                        Icon::new(if folded {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size(IconSize::Sm)
                        .color(theme.colors.fg_subtle),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("course-{course_id}")))
                    .pressable(
                        gpui_kit::Role::Link,
                        short_course_name(&node.course.name),
                        cx,
                    )
                    .rounded(theme.radius(Radius::Sm))
                    .border_1()
                    .border_color(gpui_kit::transparent_black())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .text_size(theme.text_size(TextSize::Xs))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(
                        if s.course_page == Some(course_id) && s.selected.is_none() {
                            theme.colors.accent
                        } else {
                            theme.colors.fg_subtle
                        },
                    )
                    .hover(|style| style.text_color(theme.colors.fg))
                    .on_click(move |_, _, cx| {
                        open_course.update(cx, |st, cx| st.open_course(course_id, cx));
                    })
                    .child(short_course_name(&node.course.name)),
            )
            .when(folded, |row| {
                row.child(
                    div()
                        .pr_2()
                        .text_size(theme.text_size(TextSize::Xs))
                        .text_color(theme.colors.fg_subtle)
                        .child(node.assignments.len().to_string()),
                )
            }),
    );
    if folded {
        return section;
    }
    for assignment in &node.assignments {
        let is_selected = selected == Some((node.course.id, assignment.id));
        let running = s.is_running(assignment.id);
        let course_id = node.course.id;
        let assignment_id = assignment.id;
        let state = state.clone();
        section = section.child(
            div()
                .id(SharedString::from(format!("assignment-{assignment_id}")))
                .pressable(gpui_kit::Role::Link, sidebar_label(assignment), cx)
                .aria_selected(is_selected)
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .ml_3()
                .flex()
                .items_center()
                .gap_2()
                .h(theme.control_height(ControlSize::Md))
                .px_2()
                .rounded(theme.radius(Radius::Md))
                .text_size(theme.text_size(TextSize::Sm))
                .cursor_pointer()
                .when(is_selected, |row| {
                    row.bg(theme.colors.selection).text_color(theme.colors.fg)
                })
                .when(!is_selected, |row| {
                    row.text_color(theme.colors.fg_muted)
                        .hover(|style| style.bg(theme.colors.hover))
                })
                .child(
                    Icon::new(if running {
                        IconName::Hourglass
                    } else {
                        source_icon(assignment.source)
                    })
                    .size(IconSize::Sm)
                    .color(if running {
                        theme.colors.accent
                    } else {
                        theme.colors.fg_subtle
                    }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(assignment.name.clone()),
                )
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| s.select(course_id, assignment_id, cx));
                }),
        );
    }
    section
}

/// The row's name for screen readers, which do not see the icon.
fn sidebar_label(assignment: &tata_core::workspace::Assignment) -> String {
    match assignment.source {
        tata_core::workspace::Source::Submission => assignment.name.clone(),
        other => format!("{} ({})", assignment.name, other.label()),
    }
}

/// What an assignment collects, at a glance: files, a discussion, or a
/// quiz.
pub const fn source_icon(source: tata_core::workspace::Source) -> IconName {
    match source {
        tata_core::workspace::Source::Submission => IconName::FileText,
        tata_core::workspace::Source::Discussion { .. } => IconName::MessageSquare,
        tata_core::workspace::Source::Quiz { .. } => IconName::ListChecks,
    }
}

/// Canvas course names are long ("202610-Spring 2026-CS-1010-001:…");
/// keep the part a person would say.
pub fn short_course_name(name: &str) -> String {
    let parts: Vec<&str> = name.split('-').collect();
    if parts.len() >= 5 && parts[0].chars().all(|c| c.is_ascii_digit()) {
        let code = format!("{} {}", parts[2], parts[3]);
        let term = parts[1];
        format!("{code} · {term}")
    } else {
        name.to_owned()
    }
}

/// A newer release: install it (installer copies) or download it.
fn update_card(
    state: &Entity<AppState>,
    update: UpdateState,
    cx: &App,
) -> impl IntoElement + use<> {
    use ely_core::buttons::{Button, ButtonVariant};
    let theme = cx.theme();
    let (text, action) = match update {
        UpdateState::Available {
            latest,
            installable: true,
        } => {
            let state = state.clone();
            (
                format!("TATA {latest} is available."),
                Some(
                    Button::new("update-install", "Update")
                        .icon(IconName::Download)
                        .variant(ButtonVariant::Primary)
                        .full_width()
                        .on_click(move |_, _, cx| state.update(cx, AppState::install_update)),
                ),
            )
        }
        UpdateState::Available {
            latest,
            installable: false,
        } => (
            format!("TATA {latest} is available."),
            Some(
                Button::new("update-download", "Download")
                    .icon(IconName::ExternalLink)
                    .variant(ButtonVariant::Secondary)
                    .full_width()
                    .on_click(|_, _, cx| cx.open_url(tata_update::RELEASES_URL)),
            ),
        ),
        UpdateState::Installing { latest } => (format!("Installing TATA {latest}…"), None),
        UpdateState::Installed { version } => (
            format!("TATA {version} is installed. Your workspace is unchanged."),
            Some(
                Button::new("update-restart", "Restart now")
                    .icon(IconName::RefreshCw)
                    .variant(ButtonVariant::Primary)
                    .full_width()
                    .on_click(|_, _, cx| cx.restart()),
            ),
        ),
        UpdateState::Failed { message } => (format!("Update failed: {message}"), None),
        UpdateState::Checking | UpdateState::Current => (String::new(), None),
    };
    div()
        .p_2()
        .mb_2()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(theme.radius(Radius::Md))
        .bg(theme.colors.selection)
        .text_size(theme.text_size(TextSize::Sm))
        .child(text)
        .children(action)
}

#[cfg(test)]
mod tests {
    use super::short_course_name;

    #[test]
    fn course_names_are_shortened() {
        assert_eq!(
            short_course_name("202610-Spring 2026-CS-1010-001:CS-1010-002_Combined"),
            "CS 1010 · Spring 2026"
        );
        assert_eq!(
            short_course_name("Sandbox Course-jdoe"),
            "Sandbox Course-jdoe"
        );
    }
}
