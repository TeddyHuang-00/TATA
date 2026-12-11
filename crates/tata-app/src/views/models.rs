//! Models: the language models TATA grades with, added from a preset and
//! edited as a form. Keys go to the system keyring, never into files.

use std::collections::BTreeMap;

use ely_core::{
    buttons::{Button, ButtonVariant, ConfirmButton, ConfirmMode},
    data_display::{Badge, Tone},
    forms::{Choice, Combobox, Input, InputEvent, Select, Slider, TextInput},
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, prelude::FluentBuilder, px,
};
use tata_core::{
    edit::TomlFile,
    provider::{Agent, Provider, StructuredMode},
    workspace::LibraryKind,
};
use tata_llm::{catalog::Preset, probe::TestReport};
use tata_pipeline::Secrets;
use tata_secrets::KeyringSecrets;
use tata_service::Service;

use crate::state::{AppState, run_io};

type Outcome<T> = Option<Result<T, String>>;

/// `1234` ms as `1.2 s`.
fn seconds(millis: u64) -> String {
    format!("{}.{} s", millis / 1000, millis % 1000 / 100)
}

/// The add/edit form.
struct Editor {
    /// The saved name when editing an existing model.
    original: Option<String>,
    preset: Option<Preset>,
    preset_search: Entity<TextInput>,
    name: Entity<TextInput>,
    base_url: Entity<TextInput>,
    model: Entity<TextInput>,
    key: Entity<TextInput>,
    mode: StructuredMode,
    temperature: f64,
    /// Models the server offers (`Load models`), else the catalog's.
    available: Outcome<Vec<String>>,
    loading: bool,
    test: Outcome<TestReport>,
    testing: bool,
    error: Option<String>,
}

pub struct ModelsView {
    state: Entity<AppState>,
    editor: Option<Editor>,
    /// Test results of saved models, by name.
    tests: BTreeMap<String, Outcome<TestReport>>,
    presets: Vec<Preset>,
    /// Open the add form on first render (`tata-gui settings/models/new`).
    pub open_new: bool,
}

impl ModelsView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let presets = state
            .read(cx)
            .service
            .as_ref()
            .map_or_else(Vec::new, Service::model_presets);
        Self {
            state,
            editor: None,
            tests: BTreeMap::new(),
            presets,
            open_new: std::env::args()
                .nth(1)
                .is_some_and(|a| a.ends_with("models/new")),
        }
    }

    fn service(&self, cx: &App) -> Option<Service> {
        self.state.read(cx).service.clone()
    }

    fn input(
        window: &mut Window,
        cx: &mut Context<Self>,
        text: &str,
        placeholder: &str,
        masked: bool,
    ) -> Entity<TextInput> {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).placeholder(placeholder.to_owned());
            if masked {
                input = input.masked();
            }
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

    fn open_editor(
        &mut self,
        existing: Option<&Provider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, base, model, mode, temperature) = existing.map_or_else(
            || {
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    StructuredMode::JsonSchema,
                    0.0,
                )
            },
            |p| {
                (
                    p.name.clone(),
                    p.base_url.clone(),
                    p.model.clone(),
                    p.mode,
                    p.temperature.unwrap_or(0.0),
                )
            },
        );
        let preset = self
            .service(cx)
            .and_then(|s| s.catalog().preset_for_url(&base));
        self.editor = Some(Editor {
            original: existing.map(|p| p.name.clone()),
            preset,
            preset_search: Self::input(window, cx, "", "Search providers…", false),
            name: Self::input(window, cx, &name, "e.g. deepseek", false),
            base_url: Self::input(window, cx, &base, "https://…/v1", false),
            model: Self::input(window, cx, &model, "Model name", false),
            key: Self::input(
                window,
                cx,
                "",
                "Paste the API key (kept in the system keyring)",
                true,
            ),
            mode,
            temperature,
            available: None,
            loading: false,
            test: None,
            testing: false,
            error: None,
        });
        cx.notify();
    }

    fn pick_preset(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(preset) = self.presets.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let Some(editor) = &mut self.editor else {
            return;
        };
        editor
            .base_url
            .update(cx, |i, cx| i.set_text(preset.base_url.clone(), cx));
        if editor.name.read(cx).text().trim().is_empty() {
            editor
                .name
                .update(cx, |i, cx| i.set_text(preset.id.clone(), cx));
        }
        editor.available = None;
        editor.test = None;
        editor.preset = Some(preset);
        cx.notify();
    }

    /// The form as a provider (with the typed key, if any).
    fn draft(&self, cx: &App) -> Option<(Provider, Option<String>)> {
        let editor = self.editor.as_ref()?;
        let text = |input: &Entity<TextInput>| input.read(cx).text().trim().to_owned();
        let key = Some(text(&editor.key)).filter(|k| !k.is_empty());
        Some((
            Provider {
                name: text(&editor.name),
                base_url: text(&editor.base_url),
                model: text(&editor.model),
                mode: editor.mode,
                api_key: None,
                temperature: Some(editor.temperature),
            },
            key,
        ))
    }

    /// The key to use for the draft: typed, or the saved one.
    fn draft_key(&self, provider: &Provider, typed: Option<String>) -> Option<String> {
        typed.or_else(|| {
            let original = self.editor.as_ref()?.original.clone()?;
            let saved = Provider {
                name: original,
                ..provider.clone()
            };
            KeyringSecrets.provider_key(&saved)
        })
    }

    fn load_models(&mut self, cx: &mut Context<Self>) {
        let (Some(service), Some((provider, typed))) = (self.service(cx), self.draft(cx)) else {
            return;
        };
        let key = self.draft_key(&provider, typed);
        if let Some(editor) = &mut self.editor {
            editor.loading = true;
        }
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .available_models(&provider.base_url, key)
                    .await
                    .map_err(|e| e.to_string())
            },
            |view: &mut Self, result, cx| {
                if let Some(editor) = &mut view.editor {
                    editor.loading = false;
                    editor.available = Some(result);
                }
                cx.notify();
            },
        );
    }

    fn test_draft(&mut self, cx: &mut Context<Self>) {
        let (Some(service), Some((provider, typed))) = (self.service(cx), self.draft(cx)) else {
            return;
        };
        let key = self.draft_key(&provider, typed);
        if let Some(editor) = &mut self.editor {
            editor.testing = true;
            editor.test = None;
        }
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .test_model(&provider, key)
                    .await
                    .map_err(|e| e.to_string())
            },
            |view: &mut Self, result, cx| {
                if let Some(editor) = &mut view.editor {
                    editor.testing = false;
                    editor.test = Some(result);
                }
                cx.notify();
            },
        );
    }

    fn test_saved(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(service) = self.service(cx) else {
            return;
        };
        let Ok(provider) = service.pipeline().workspace.provider(&name) else {
            return;
        };
        self.tests.insert(name.clone(), None);
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .test_model(&provider, None)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                view.tests.insert(name, Some(result));
                cx.notify();
            },
        );
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (Some(service), Some((provider, typed))) = (self.service(cx), self.draft(cx)) else {
            return;
        };
        let original = self.editor.as_ref().and_then(|e| e.original.clone());
        let result = (|| -> Result<(), String> {
            // A rename moves the file first so every assignment using the
            // model follows it; then the new contents are written.
            if let Some(old) = original.as_ref().filter(|o| **o != provider.name) {
                service
                    .rename_library_item(LibraryKind::Provider, old, &provider.name)
                    .map_err(|e| e.to_string())?;
            }
            service
                .save_provider(&provider)
                .map_err(|e| e.to_string())?;
            // Keys are stored per model name: move the old one on a rename.
            let key = typed.or_else(|| {
                original
                    .as_ref()
                    .filter(|o| **o != provider.name)
                    .and_then(|o| {
                        KeyringSecrets.provider_key(&Provider {
                            name: o.clone(),
                            ..provider.clone()
                        })
                    })
            });
            if let Some(key) = key {
                KeyringSecrets::set_provider_key(&provider, &key).map_err(|e| e.to_string())?;
            }
            if let Some(old) = original.filter(|o| *o != provider.name) {
                let _ = KeyringSecrets::set_provider_key(
                    &Provider {
                        name: old,
                        ..provider.clone()
                    },
                    "",
                );
            }
            Ok(())
        })();
        match result {
            Ok(()) => self.editor = None,
            Err(e) => {
                if let Some(editor) = &mut self.editor {
                    editor.error = Some(e);
                }
            }
        }
        self.state.update(cx, |s, cx| {
            s.revision += 1;
            cx.notify();
        });
    }

    fn delete(&self, name: &str, cx: &mut Context<Self>) {
        if let Some(service) = self.service(cx) {
            // Read it first: its key is found by its settings.
            let saved = service.pipeline().workspace.provider(name).ok();
            match service.delete_provider(name) {
                Ok(()) => {
                    if let Some(p) = saved {
                        let _ = KeyringSecrets::set_provider_key(&p, "");
                    }
                }
                Err(e) => self.state.update(cx, |s, cx| s.fail(&e.to_string(), cx)),
            }
        }
        self.state.update(cx, |s, cx| {
            s.revision += 1;
            cx.notify();
        });
    }

    fn make_default(&self, name: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service(cx) else {
            return;
        };
        let path = service.pipeline().workspace.config_path();
        let _ = TomlFile::open(&path).and_then(|mut f| {
            f.set("grading", "provider", name)?;
            f.save()
        });
        self.state.update(cx, |s, cx| {
            s.revision += 1;
            cx.notify();
        });
    }

    #[allow(clippy::too_many_lines)]
    fn editor_view(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let editor = self.editor.as_ref()?;
        let theme = cx.theme();
        let label = |text: &'static str| {
            div()
                .text_size(theme.text_size(TextSize::Sm))
                .font_weight(FontWeight::MEDIUM)
                .child(text)
        };
        let preset = Combobox::new(
            "model-preset",
            &editor.preset_search,
            self.presets
                .iter()
                .map(|p| Choice::new(p.id.clone(), p.name.clone()).note(p.base_url.clone())),
        )
        .on_change(cx.listener(|view, v: &SharedString, _, cx| view.pick_preset(v, cx)));
        let preset_id = editor.preset.as_ref().map(|p| p.id.clone());
        let catalog = self.service(cx).map(|s| s.catalog());
        let models: Vec<String> = match &editor.available {
            Some(Ok(list)) => list.clone(),
            _ => preset_id
                .as_deref()
                .zip(catalog.as_ref())
                .map_or_else(Vec::new, |(id, c)| {
                    c.models(id).into_iter().map(|m| m.id).collect()
                }),
        };
        let model = Combobox::new(
            "model-id",
            &editor.model,
            models.iter().map(|m| Choice::new(m.clone(), m.clone())),
        )
        .free()
        .on_change(cx.listener(|view, v: &SharedString, _, cx| {
            // A known model suggests its structured-output mode.
            let info = view.service(cx).and_then(|s| {
                let id = view.editor.as_ref()?.preset.as_ref().map(|p| p.id.clone());
                s.catalog().model(id.as_deref(), v)
            });
            if let (Some(editor), Some(info)) = (&mut view.editor, info) {
                editor.mode = info.mode;
            }
            cx.notify();
        }));
        let model_text = editor.model.read(cx).text().to_owned();
        let known = catalog
            .as_ref()
            .and_then(|c| c.model(preset_id.as_deref(), &model_text));
        let mode = Select::new(
            "model-mode",
            StructuredMode::ALL.map(|m| {
                Choice::new(format!("{m:?}"), m.label()).note(match m {
                    StructuredMode::JsonSchema => "Most reliable, if the server supports it",
                    StructuredMode::ToolCall => "Works with most servers",
                    StructuredMode::Json => "For servers with neither",
                })
            }),
        )
        .selected(format!("{:?}", editor.mode))
        .on_change(cx.listener(|view, v: &SharedString, _, cx| {
            if let (Some(editor), Some(m)) = (
                &mut view.editor,
                StructuredMode::ALL
                    .into_iter()
                    .find(|m| format!("{m:?}") == v.as_ref()),
            ) {
                editor.mode = m;
            }
            cx.notify();
        }));
        let this = cx.entity().downgrade();
        let temperature = Slider::new("model-temperature", editor.temperature)
            .range(0.0, 1.0)
            .step(0.1)
            .on_change(move |v, _, cx| {
                let _ = this.update(cx, |view, cx| {
                    if let Some(editor) = &mut view.editor {
                        editor.temperature = (v * 10.0).round() / 10.0;
                    }
                    cx.notify();
                });
            });
        let agent = Agent::from_url(editor.base_url.read(cx).text());
        let needs_key = agent.is_none() && editor.preset.as_ref().is_none_or(|p| !p.local);
        let key_hint = editor
            .preset
            .as_ref()
            .and_then(|p| p.key_env.clone())
            .map_or_else(String::new, |env| format!(" (often in {env})"));
        let saved_key = editor.original.is_some() && editor.key.read(cx).text().is_empty();
        let field = |title: &'static str, control: AnyElement, note: Option<String>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(label(title))
                .child(control)
                .children(note.map(Caption::new))
        };
        let test_status: Option<AnyElement> = if editor.testing {
            Some(Caption::new("Testing…").into_any_element())
        } else {
            editor.test.as_ref().map(|t| match t {
                Ok(r) => Badge::new(format!("Answered in {}", seconds(r.millis)))
                    .tone(Tone::Success)
                    .into_any_element(),
                Err(e) => Caption::new(e.clone()).into_any_element(),
            })
        };
        let load_status = match &editor.available {
            _ if editor.loading => Some("Loading models…".to_owned()),
            Some(Ok(list)) => Some(format!("{} models on this server", list.len())),
            Some(Err(e)) => Some(e.clone()),
            None => None,
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_4()
                .p_4()
                .rounded(theme.radius(Radius::Lg))
                .border_1()
                .border_color(theme.colors.accent)
                .bg(theme.colors.surface)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(
                    if editor.original.is_some() {
                        "Edit model"
                    } else {
                        "Add a model"
                    },
                ))
                .child(field(
                    "Provider",
                    preset.into_any_element(),
                    Some(editor.preset.as_ref().map_or_else(
                        || "Pick where the model runs; this fills in the address.".to_owned(),
                        |p| format!("{} · {}", p.name, p.base_url),
                    )),
                ))
                .when_some(agent, |d, agent| {
                    d.child(Caption::new(format!(
                        "TATA runs {} on this computer, signed in to your own plan, with its \
                         tools turned off. Install it, then run {} once in a terminal to sign in. Grading \
                         counts against the plan's usage limits.",
                        agent.label(),
                        agent.program()
                    )))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_4()
                        .child(div().w(px(220.)).child(field(
                            "Name in TATA",
                            Input::new(&editor.name).into_any_element(),
                            None,
                        )))
                        .when(agent.is_none(), |d| {
                            d.child(div().flex_1().min_w(px(260.)).child(field(
                                "Server address",
                                Input::new(&editor.base_url).into_any_element(),
                                None,
                            )))
                        }),
                )
                .when(needs_key, |d| {
                    d.child(field(
                        "API key",
                        Input::new(&editor.key).into_any_element(),
                        Some(if saved_key {
                            "A key is saved; leave this empty to keep it.".to_owned()
                        } else {
                            format!("From the provider's website{key_hint}.")
                        }),
                    ))
                })
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap_2()
                        .child(div().flex_1().child(field(
                            "Model",
                            model.into_any_element(),
                            known.as_ref().map(|k| {
                                format!(
                                    "{}{}{}",
                                    k.name,
                                    if k.vision { " · sees images" } else { "" },
                                    k.context.map_or_else(String::new, |c| format!(
                                        " · {}k context",
                                        c / 1000
                                    ))
                                )
                            }),
                        )))
                        .child(
                            Button::new("model-load", "Load models")
                                .icon(IconName::RefreshCw)
                                .variant(ButtonVariant::Secondary)
                                .size(ControlSize::Sm)
                                .on_click(cx.listener(|view, _, _, cx| view.load_models(cx))),
                        ),
                )
                .children(load_status.map(Caption::new))
                .when(agent.is_none(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_4()
                            .child(div().w(px(260.)).child(field(
                                "Structured output",
                                mode.into_any_element(),
                                known.as_ref().map(|k| {
                                    format!("Recommended for this model: {}", k.mode.label())
                                }),
                            )))
                            .child(div().w(px(220.)).child(field(
                                "Temperature",
                                temperature.into_any_element(),
                                Some(format!(
                                    "{:.1} (0 grades most consistently)",
                                    editor.temperature
                                )),
                            ))),
                    )
                })
                .children(editor.error.clone().map(|e| {
                    div()
                        .p_2()
                        .rounded(theme.radius(Radius::Md))
                        .bg(theme.colors.danger_subtle)
                        .text_size(theme.text_size(TextSize::Sm))
                        .child(e)
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("model-save", "Save")
                                .icon(IconName::Save)
                                .variant(ButtonVariant::Primary)
                                .on_click(cx.listener(|view, _, _, cx| view.save(cx))),
                        )
                        .child(
                            Button::new("model-test", "Test")
                                .icon(IconName::Play)
                                .variant(ButtonVariant::Secondary)
                                .disabled(editor.testing)
                                .on_click(cx.listener(|view, _, _, cx| view.test_draft(cx))),
                        )
                        .child(
                            Button::new("model-cancel", "Cancel")
                                .icon(IconName::X)
                                .variant(ButtonVariant::Ghost)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.editor = None;
                                    cx.notify();
                                })),
                        )
                        .children(test_status),
                )
                .into_any_element(),
        )
    }
}

impl Render for ModelsView {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.open_new) {
            self.open_editor(None, window, cx);
        }
        let Some(service) = self.service(cx) else {
            return div()
                .child(Caption::new("Open a workspace first."))
                .into_any_element();
        };
        let ws = service.pipeline().workspace.clone();
        let default = ws.default_settings().ok().and_then(|s| s.grading.provider);
        let names = ws.library_names(LibraryKind::Provider).unwrap_or_default();
        let theme = cx.theme();
        let mut list = div().flex().flex_col().gap_3();
        for name in &names {
            let provider = ws.provider(name);
            let is_default = default.as_deref() == Some(name.as_str());
            let (detail, key) = match &provider {
                Ok(p) if p.agent().is_some() => (
                    format!(
                        "{} · {} on this computer",
                        p.model,
                        p.agent().map_or("", |a| a.label())
                    ),
                    "uses your plan",
                ),
                Ok(p) => {
                    let local =
                        p.base_url.contains("localhost") || p.base_url.contains("127.0.0.1");
                    let key = if local {
                        "no key needed"
                    } else if KeyringSecrets.provider_key(p).is_some() {
                        "key saved"
                    } else {
                        "needs a key"
                    };
                    (
                        format!("{} · {} · {}", p.model, p.base_url, p.mode.label()),
                        key,
                    )
                }
                Err(e) => (e.to_string(), ""),
            };
            let test: Option<AnyElement> = match self.tests.get(name) {
                Some(None) => Some(Caption::new("Testing…").into_any_element()),
                Some(Some(Ok(r))) => Some(
                    Badge::new(format!("Answered in {}", seconds(r.millis)))
                        .tone(Tone::Success)
                        .into_any_element(),
                ),
                Some(Some(Err(e))) => Some(Caption::new(e.clone()).into_any_element()),
                None => None,
            };
            let n_test = name.clone();
            let n_edit = name.clone();
            let n_default = name.clone();
            let n_delete = name.clone();
            let this = cx.entity().downgrade();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded(theme.radius(Radius::Lg))
                    .border_1()
                    .border_color(theme.colors.border)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                            .when(is_default, |d| {
                                d.child(Badge::new("default").tone(Tone::Info))
                            })
                            .when(!key.is_empty(), |d| {
                                d.child(Badge::new(key).tone(if key == "needs a key" {
                                    Tone::Warning
                                } else {
                                    Tone::Neutral
                                }))
                            })
                            .child(div().flex_1())
                            .child(
                                Button::new(SharedString::from(format!("test-{name}")), "Test")
                                    .icon(IconName::Play)
                                    .variant(ButtonVariant::Ghost)
                                    .size(ControlSize::Sm)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.test_saved(n_test.clone(), cx);
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("edit-{name}")), "Edit")
                                    .icon(IconName::Pencil)
                                    .variant(ButtonVariant::Ghost)
                                    .size(ControlSize::Sm)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        let existing = view.service(cx).and_then(|s| {
                                            s.pipeline().workspace.provider(&n_edit).ok()
                                        });
                                        view.open_editor(existing.as_ref(), window, cx);
                                    })),
                            )
                            .when(!is_default, |d| {
                                d.child(
                                    Button::new(
                                        SharedString::from(format!("default-{name}")),
                                        "Make default",
                                    )
                                    .icon(IconName::Star)
                                    .variant(ButtonVariant::Ghost)
                                    .size(ControlSize::Sm)
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| view.make_default(&n_default, cx),
                                    )),
                                )
                            })
                            .child(
                                ConfirmButton::new(
                                    SharedString::from(format!("delete-{name}")),
                                    "Delete",
                                    ConfirmMode::Twice,
                                )
                                .armed_label("Click again to delete")
                                .size(ControlSize::Sm)
                                .on_confirm(move |_, cx| {
                                    let _ = this.update(cx, |view, cx| view.delete(&n_delete, cx));
                                }),
                            ),
                    )
                    .child(Caption::new(detail))
                    .children(test),
            );
        }
        let editor = self.editor_view(cx);
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().min_w_0().child(Caption::new(
                        "The language models TATA can grade with. The default is used unless a course or assignment picks another.",
                    )))
                    .when(self.editor.is_none(), |d| {
                        d.child(
                            Button::new("model-add", "Add a model")
                                .icon(IconName::Plus)
                                .variant(ButtonVariant::Primary)
                                .size(ControlSize::Sm)
                                .on_click(cx.listener(|view, _, window, cx| view.open_editor(None, window, cx))),
                        )
                    }),
            )
            .children(editor)
            .when(names.is_empty() && self.editor.is_none(), |d| {
                d.child(Caption::new("No models yet. Add one from a preset."))
            })
            .child(list)
            .into_any_element()
    }
}
