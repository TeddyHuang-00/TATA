//! The window frame: course sidebar on the left, the open assignment on the
//! right.

use ely_core::{
    buttons::{ButtonVariant, IconButton},
    feedback::EmptyState,
    layout::Sidebar,
    primitives::{FocusScope, Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Mode, Radius, TextSize, Theme},
    typography::Caption,
};
use gpui_kit::{
    App, AppContext, ClickEvent, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};

use crate::{
    state::{AppState, Appearance, CourseNode, Density, SettingsSection, UpdateState},
    views::{
        assignment::AssignmentView, course::CourseView, layout::Width, library::LibraryView,
        review::ReviewView, settings::SettingsView, setup::SetupView,
    },
};

pub struct Shell {
    focus: FocusHandle,
    state: Entity<AppState>,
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
}

impl Shell {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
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
            state,
            assignment,
            review,
            course,
            library,
            settings,
            setup: None,
            sidebar_folded: None,
            last_selected: None,
        }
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
        let toggle = cx.listener(move |shell: &mut Self, _: &ClickEvent, _, cx| {
            shell.sidebar_folded = Some(!folded);
            cx.notify();
        });
        let nav = if folded {
            rail(&self.state, Box::new(toggle), cx).into_any_element()
        } else {
            sidebar(&self.state, Box::new(toggle), cx).into_any_element()
        };
        let colors = &cx.theme().colors;
        let state = self.state.read(cx);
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
                    .body(error.clone()),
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
            welcome(state.courses.is_empty()).into_any_element()
        };

        FocusScope::new(&self.focus)
            .root()
            .size_full()
            .flex()
            .bg(colors.bg)
            .text_color(colors.fg)
            .child(Sidebar::new("courses", folded).child(nav))
            .child(div().flex_1().h_full().min_w_0().child(content))
    }
}

fn welcome(no_courses: bool) -> impl IntoElement {
    let (title, body) = if no_courses {
        (
            "Welcome to TATA",
            "Import a course from Canvas to get started. Its assignments will appear on the left.",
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
        .child(EmptyState::new("welcome", IconName::NotebookPen, title).body(body))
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
    let mut column = div()
        .id("course-list")
        .size_full()
        .flex()
        .flex_col()
        .gap_4()
        .p_3()
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .pt_1()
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
                ),
        );
    for node in &s.courses {
        column = column.child(course_section(state, node, s.selected, cx));
    }
    if s.courses.is_empty() && s.error.is_none() {
        column = column.child(div().px_2().child(Caption::new("No courses yet.")));
    }
    let open = state.clone();
    let library = state.clone();
    column.child(
        div()
            .mt_auto()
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
                        settings
                            .update(cx, |s, cx| s.open_settings(SettingsSection::Appearance, cx));
                    })
            }),
    )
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
        return section.max_w(px(260.));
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
                        IconName::FileText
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
    section.max_w(px(260.))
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
