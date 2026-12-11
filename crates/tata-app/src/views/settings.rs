//! Settings: appearance, Canvas, models, grading and similarity defaults, and
//! About. Every value is a form field; nothing is edited as text files.

use ely_core::{
    buttons::{Button, ButtonVariant, SegmentedControl},
    data_display::{Badge, Tone},
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use crate::{
    state::{AppState, Appearance, Density, SettingsSection, UI_SCALES, UpdateState},
    views::{
        models::ModelsView,
        settings_form::{Level, Part, SettingsForm},
        setup::{SetupCard, SetupView},
        shell::logo,
        widgets::{Page, Pressable},
    },
};

const REPO: &str = "https://github.com/TeddyHuang-00/TATA";

pub struct SettingsView {
    state: Entity<AppState>,
    grading: Entity<SettingsForm>,
    similarity: Entity<SettingsForm>,
    /// Created on first use (they need the window for their text fields).
    canvas: Option<Entity<SetupView>>,
    models: Entity<ModelsView>,
}

impl SettingsView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let grading =
            cx.new(|cx| SettingsForm::new(state.clone(), Level::Workspace, Part::Grading, cx));
        let similarity =
            cx.new(|cx| SettingsForm::new(state.clone(), Level::Workspace, Part::Similarity, cx));
        let models = cx.new(|cx| ModelsView::new(state.clone(), cx));
        Self {
            state,
            grading,
            similarity,
            canvas: None,
            models,
        }
    }

    fn setup_card(
        &mut self,
        card: SetupCard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SetupView> {
        self.canvas
            .get_or_insert_with(|| {
                let state = self.state.clone();
                cx.new(|cx| {
                    let mut view = SetupView::new(state, window, cx);
                    view.only = Some(card);
                    view
                })
            })
            .clone()
    }
}

fn field(
    title: &'static str,
    help: &'static str,
    control: AnyElement,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_4()
        .py_3()
        .border_b_1()
        .border_color(theme.colors.border)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(Caption::new(help)),
        )
        .child(control)
}

fn appearance(state: &Entity<AppState>, cx: &App) -> AnyElement {
    let s = state.read(cx);
    let theme_state = state.clone();
    let mut theme = SegmentedControl::new("pref-theme", s.appearance.label());
    for a in Appearance::ALL {
        theme = theme.segment(a.label(), a.label(), None);
    }
    let theme = theme.on_change(move |v, _, cx| {
        if let Some(a) = Appearance::ALL
            .into_iter()
            .find(|a| a.label() == v.as_ref())
        {
            theme_state.update(cx, |s, cx| s.set_display(|p| p.appearance = a, cx));
        }
    });

    let scale_label = |f: f32| format!("{:.0} %", f * 100.0);
    let scale_state = state.clone();
    let mut scale =
        SegmentedControl::new("pref-scale", SharedString::from(scale_label(s.ui_scale)));
    for f in UI_SCALES {
        let label = scale_label(f);
        scale = scale.segment(label.clone(), label, None);
    }
    let scale = scale.on_change(move |v, _, cx| {
        if let Some(f) = UI_SCALES
            .into_iter()
            .find(|f| scale_label(*f) == v.as_ref())
        {
            scale_state.update(cx, |s, cx| s.set_display(|p| p.ui_scale = f, cx));
        }
    });

    let density_label = |d: Density| match d {
        Density::Compact => "Compact",
        Density::Standard => "Standard",
        Density::Comfortable => "Comfortable",
    };
    let density_state = state.clone();
    let all = [Density::Compact, Density::Standard, Density::Comfortable];
    let mut density = SegmentedControl::new("pref-density", density_label(s.density));
    for d in all {
        density = density.segment(density_label(d), density_label(d), None);
    }
    let density = density.on_change(move |v, _, cx| {
        if let Some(d) = all.into_iter().find(|d| density_label(*d) == v.as_ref()) {
            density_state.update(cx, |s, cx| s.set_display(|p| p.density = d, cx));
        }
    });

    div()
        .flex()
        .flex_col()
        .child(field(
            "Theme",
            "Follow the system, or always light or dark.",
            theme.into_any_element(),
            cx,
        ))
        .child(field(
            "Interface size",
            "Makes text and controls larger or smaller.",
            scale.into_any_element(),
            cx,
        ))
        .child(field(
            "Density",
            "How much room buttons and fields take.",
            density.into_any_element(),
            cx,
        ))
        .into_any_element()
}

fn about(state: &Entity<AppState>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let s = state.read(cx);
    let version = env!("CARGO_PKG_VERSION");
    let check = {
        let state = state.clone();
        Button::new("about-check", "Check for updates")
            .icon(IconName::RefreshCw)
            .variant(ButtonVariant::Secondary)
            .size(ControlSize::Sm)
            .disabled(matches!(
                s.update,
                Some(UpdateState::Checking | UpdateState::Installing { .. })
            ))
            .on_click(move |_, _, cx| state.update(cx, AppState::check_for_update_now))
    };
    let status: AnyElement = match &s.update {
        None => Caption::new("TATA checks for updates when it starts.").into_any_element(),
        Some(UpdateState::Checking) => Caption::new("Checking…").into_any_element(),
        Some(UpdateState::Current) => Badge::new(format!("{version} is the newest release"))
            .tone(Tone::Success)
            .into_any_element(),
        Some(UpdateState::Available {
            latest,
            installable: true,
        }) => {
            let state = state.clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(Badge::new(format!("{latest} is available")).tone(Tone::Warning))
                .child(
                    Button::new("about-install", "Update")
                        .icon(IconName::Download)
                        .variant(ButtonVariant::Primary)
                        .size(ControlSize::Sm)
                        .on_click(move |_, _, cx| state.update(cx, AppState::install_update)),
                )
                .into_any_element()
        }
        Some(UpdateState::Available {
            latest,
            installable: false,
        }) => div()
            .flex()
            .items_center()
            .gap_2()
            .child(Badge::new(format!("{latest} is available")).tone(Tone::Warning))
            .child(Caption::new(
                "Update it with the package manager you installed TATA with.",
            ))
            .into_any_element(),
        Some(UpdateState::Installing { latest }) => {
            Caption::new(format!("Installing {latest}…")).into_any_element()
        }
        Some(UpdateState::Installed { version }) => {
            Badge::new(format!("{version} installed; restart TATA to use it"))
                .tone(Tone::Success)
                .into_any_element()
        }
        Some(UpdateState::Failed { message }) => Caption::new(message.clone()).into_any_element(),
    };
    let link = |id: &'static str, label: &'static str, icon: IconName, url: String| {
        Button::new(id, label)
            .icon(icon)
            .variant(ButtonVariant::Ghost)
            .size(ControlSize::Sm)
            .on_click(move |_, _, cx| cx.open_url(&url))
    };
    let workspace = s.pipeline.as_ref().map(|p| p.workspace.root().to_owned());
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .child(logo(64.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(theme.text_size(TextSize::Xl))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("TATA {version}")),
                        )
                        .child(Caption::new("Grade Canvas assignments with AI, and stay in control.")),
                ),
        )
        .child(div().flex().flex_wrap().items_center().gap_3().child(check).child(status))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .child(link("about-repo", "Source code", IconName::ExternalLink, REPO.to_owned()))
                .child(link("about-changes", "What's new", IconName::FileText, format!("{REPO}/releases")))
                .child(link("about-issue", "Report a problem", IconName::OctagonAlert, format!("{REPO}/issues/new"))),
        )
        .when_some(workspace, |d, root| {
            let shown = root.display().to_string();
            d.child(field(
                "Workspace",
                "Where your courses, grades, and library live.",
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(Caption::new(shown))
                    .child(
                        Button::new("about-reveal", "Open folder")
                            .icon(IconName::FolderOpen)
                            .variant(ButtonVariant::Ghost)
                            .size(ControlSize::Sm)
                            .on_click(move |_, _, cx| cx.open_with_system(&root)),
                    )
                    .child({
                        let state = state.clone();
                        Button::new("about-workspace", "Use another…")
                            .icon(IconName::RefreshCw)
                            .variant(ButtonVariant::Ghost)
                            .size(ControlSize::Sm)
                            .on_click(move |_, _, cx| {
                                state.update(cx, |_, cx| AppState::pick_workspace(cx));
                            })
                    })
                    .into_any_element(),
                cx,
            ))
        })
        .child(
            div()
                .p_3()
                .rounded(theme.radius(Radius::Md))
                .bg(theme.colors.sunken)
                .child(Caption::new(
                    "MIT License. Named after TATA, the robot from Arknights: Endfield; not affiliated with or endorsed by the game's makers.",
                )),
        )
        .into_any_element()
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self
            .state
            .read(cx)
            .settings
            .unwrap_or(SettingsSection::Appearance);
        let theme = cx.theme();
        let mut nav = div().flex().flex_col().gap_0p5().w(px(200.)).flex_none();
        for section in SettingsSection::ALL {
            let selected = section == current;
            let state = self.state.clone();
            nav = nav.child(
                div()
                    .id(SharedString::from(format!("settings-{}", section.label())))
                    .pressable(gpui_kit::Role::Tab, section.label(), cx)
                    .aria_selected(selected)
                    .border_1()
                    .border_color(gpui_kit::transparent_black())
                    .px_3()
                    .py_1p5()
                    .rounded(theme.radius(Radius::Md))
                    .cursor_pointer()
                    .text_size(theme.text_size(TextSize::Sm))
                    .when(selected, |d| {
                        d.bg(theme.colors.selection).font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |d| d.hover(|s| s.bg(theme.colors.hover)))
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.open_settings(section, cx));
                    })
                    .child(section.label()),
            );
        }
        let body: AnyElement = match current {
            SettingsSection::Appearance => appearance(&self.state, cx),
            SettingsSection::Canvas => self
                .setup_card(SetupCard::Canvas, window, cx)
                .into_any_element(),
            SettingsSection::Models => self.models.clone().into_any_element(),
            SettingsSection::Grading => self.grading.clone().into_any_element(),
            SettingsSection::Similarity => self.similarity.clone().into_any_element(),
            SettingsSection::About => about(&self.state, cx),
        };
        div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                Page::new("Settings")
                    .subtitle("How TATA looks and grades, for every course.")
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_6()
                            .child(nav)
                            .child(div().flex_1().min_w(px(320.)).max_w(px(860.)).child(body)),
                    ),
            )
    }
}
