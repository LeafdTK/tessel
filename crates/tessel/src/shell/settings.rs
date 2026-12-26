//! settings: the window's layout and look, changed by pointing and clicking.
//!
//! everything here is written to `ui.json`, the same file an agent edits and
//! the window watches. so there is one truth: a setting changed here shows up
//! in the file, and a file edited by hand shows up here.

use super::*;
use gpui_kit::base::test_support::Observed;
use gpui_kit::component::Icon;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::switch::Switch;
use serde_json::{Map, Value, json};

/// accents to pick from. none of them is a status colour: those mean something.
const ACCENTS: [(&str, &str, Option<&str>); 7] = [
    ("default", "The theme's own", None),
    ("blue", "Blue", Some("#0a84ff")),
    ("indigo", "Indigo", Some("#5e5ce6")),
    ("purple", "Purple", Some("#a050dc")),
    ("pink", "Pink", Some("#e5457a")),
    ("teal", "Teal", Some("#1f9eb8")),
    ("graphite", "Graphite", Some("#6e6e73")),
];

/// the pages of settings, in the rail.
pub(crate) const SECTIONS: [(&str, &str, &str); 16] = [
    ("you", "You", "icons/circle-user-round.svg"),
    ("appearance", "Appearance", "icons/sun-moon.svg"),
    ("conversation", "Chat", "icons/message-square.svg"),
    ("notifications", "Notifications", "icons/bell.svg"),
    ("shortcuts", "Shortcuts", "icons/keyboard.svg"),
    ("models", "Models", "icons/box.svg"),
    ("agents", "Agents", "icons/bot.svg"),
    ("connections", "Connections", "icons/plug.svg"),
    ("usage", "Usage", "icons/gauge.svg"),
    ("factory", "Factory", "icons/factory.svg"),
    ("design", "App designs", "icons/swatch-book.svg"),
    ("scripts", "Scripts", "icons/play.svg"),
    ("terminal", "Terminal", "icons/square-terminal.svg"),
    ("hosts", "Hosts", "icons/server.svg"),
    ("keys", "Keys", "icons/key-round.svg"),
    ("customize", "Customize", "icons/layout-dashboard.svg"),
];

impl Shell {
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = true;
        self.focus_settings = true;
        self.confirm_reset = false;
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        cx.notify();
    }

    /// what `ui.json` says now, as an object. no file is an empty one.
    pub(crate) fn ui_file(&self) -> Map<String, Value> {
        self.ui_path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| crate::ui::desktop_overlay(v).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    /// change `ui.json` and show the result at once.
    pub(crate) fn edit_ui(&mut self, change: impl FnOnce(&mut Map<String, Value>), window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.ui_path.clone() else {
            self.error = Some("Settings are saved to ui.json, and this window wasn't started with one.".into());
            cx.notify();
            return;
        };
        let mut file = self.ui_file();
        change(&mut file);
        let text = serde_json::to_string_pretty(&Value::Object(file)).unwrap_or_else(|_| "{}".into()) + "\n";
        if let Err(e) = std::fs::write(&path, text) {
            self.error = Some(format!("Couldn't save {}: {e}.", path.display()));
        }
        self.poll_ui(window, cx);
        cx.notify();
    }

    /// set one key inside an object at the top of the file, making the object if needed.
    pub(crate) fn set_in(file: &mut Map<String, Value>, section: &str, key: &str, value: Option<Value>) {
        let entry = file.entry(section.to_owned()).or_insert_with(|| json!({}));
        // `"theme": "orchard"` is shorthand for `{"base": "orchard"}`.
        if let Value::String(base) = entry {
            *entry = json!({ "base": base.clone() });
        }
        if let Value::Object(obj) = entry {
            match value {
                Some(v) => {
                    obj.insert(key.to_owned(), v);
                }
                None => {
                    obj.remove(key);
                }
            }
            if obj.is_empty() {
                file.remove(section);
            }
        }
    }

    pub(crate) fn set_accent(&mut self, hex: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_ui(
            |f| {
                for appearance in ["light", "dark"] {
                    let theme = f.entry("theme".to_owned()).or_insert_with(|| json!({}));
                    if let Value::String(base) = theme {
                        *theme = json!({ "base": base.clone() });
                    }
                    if let Value::Object(t) = theme {
                        let colours = t.entry(appearance.to_owned()).or_insert_with(|| json!({}));
                        if let Value::Object(c) = colours {
                            match &hex {
                                Some(h) => {
                                    c.insert("accent".into(), json!(h));
                                }
                                None => {
                                    c.remove("accent");
                                }
                            }
                            if c.is_empty() {
                                t.remove(appearance);
                            }
                        }
                        if t.is_empty() {
                            f.remove("theme");
                        }
                    }
                }
            },
            window,
            cx,
        );
    }

    /// open `ui.json` in the text editor, writing the current choice first if there is no file.
    pub(crate) fn open_ui_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.ui_path.clone() else { return };
        if !path.exists() {
            let _ = std::fs::write(&path, "{ \"theme\": \"tessel\" }\n");
        }
        #[cfg(target_os = "macos")]
        super::detached(std::process::Command::new("open").arg("-t").arg(&path));
        cx.notify();
    }

    fn reset_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.confirm_reset {
            self.confirm_reset = true;
            cx.notify();
            return;
        }
        self.confirm_reset = false;
        if let Some(path) = self.ui_path.clone() {
            let _ = std::fs::remove_file(path);
        }
        self.poll_ui(window, cx);
        cx.notify();
    }

    // ---- drawing -------------------------------------------------------------

    pub(crate) fn settings_layer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let file = self.ui_file();
        let theme = &self.ui.theme;
        let base = match theme.base.unwrap_or_default() {
            crate::ui::Base::Tessel => "tessel",
            crate::ui::Base::Orchard => "orchard",
        };
        let appearance = match theme.dark.flatten() {
            None => "system",
            Some(false) => "light",
            Some(true) => "dark",
        };
        let size = crate::theme::SCALES.iter().find(|(_, v)| (theme.scale.unwrap_or(1.0) - v).abs() < 0.001).map_or("default", |(n, _)| *n);
        let accent_hex = theme.light.iter().rev().find(|(t, _)| *t == crate::ui::Token::Accent).map(|(_, c)| *c);
        let accent = ACCENTS.iter().find(|(_, _, h)| h.and_then(crate::ui::hex) == accent_hex).map_or("default", |(id, ..)| *id);
        let own_layout = file.contains_key("root");
        let t = self.transcript_opts;

        let _ = base;
        let density = if theme.compact.unwrap_or(false) { "compact" } else { "islands" };
        let material = if theme.glass.unwrap_or(false) {
            "glass"
        } else if theme.felt.unwrap_or(false) {
            "felt"
        } else {
            "solid"
        };
        let appearance_rows = v_flex()
            .child(self.setting_row(
                "Mode",
                "",
                self.segmented("appearance", &[("system", "System"), ("light", "Light"), ("dark", "Dark")], appearance, cx, |this, v, w, cx| {
                    this.edit_ui(|f| Self::set_in(f, "theme", "appearance", (v != "system").then(|| json!(v))), w, cx)
                }),
            ))
            .child(self.picture_row("Theme", "", self.theme_gallery(cx)))
            .child(self.setting_row("Accent", "", self.swatches(accent, cx)))
            .child(self.setting_row(
                "Interface size",
                "",
                self.segmented("size", &[("compact", "Small"), ("default", "Default"), ("large", "Large")], size, cx, |this, v, w, cx| {
                    this.edit_ui(|f| Self::set_in(f, "theme", "size", (v != "default").then(|| json!(v))), w, cx)
                }),
            ))
            .child(self.setting_row("Font", "", self.font_picker("font-pick", crate::theme::ui_font(theme.font.as_deref()).unwrap_or("System").to_owned(), true, cx)))
            .child(self.picture_row("Characters", "", self.feature_chips(cx)))
            .child(self.picture_row(
                "Material",
                "",
                self.pictures("material", &[("solid", "Solid", pic_solid), ("glass", "Glass", pic_glass), ("felt", "Felt", pic_felt)], material, cx, |this, v, w, cx| {
                    this.run_key("theme.material", json!({"material": v}), w, cx);
                }),
            ))
            .when(material == "glass", |d| {
                let on = theme.glow.unwrap_or(false);
                d.child(self.setting_row(
                    "Glow",
                    "Light under the glass: blue while an agent works, orange when it needs you, green when it finishes.",
                    gpui_kit::component::switch::Switch::new("theme-glow").checked(on).on_click(cx.listener(move |this, on: &bool, w, cx| {
                        this.run_key("theme.glow", json!({"on": *on}), w, cx);
                    })),
                ))
            })
            .child(self.picture_row(
                "Density",
                "",
                self.pictures("density", &[("islands", "Roomy", pic_islands), ("compact", "Compact", pic_compact)], density, cx, |this, v, w, cx| {
                    this.run_key("theme.density", json!({"density": v}), w, cx);
                }),
            ));

        let message = self.ui.theme.message_size.unwrap_or(crate::ui::MESSAGE_SIZE);
        let message_name: &'static str = match message as i32 {
            14 => "14",
            15 => "15",
            18 => "18",
            20 => "20",
            _ => "16",
        };
        let conversation_rows = v_flex()
            .child(self.setting_row(
                "Message text",
                "",
                self.segmented("message-size", &[("14", "14"), ("15", "15"), ("16", "16"), ("18", "18"), ("20", "20")], message_name, cx, |this, v, w, cx| {
                    let n: f64 = v.parse().unwrap_or(16.0);
                    this.edit_ui(|f| Self::set_in(f, "theme", "message_size", Some(json!(n))), w, cx)
                }),
            ))
            .child(self.setting_row(
                "Your messages",
                "",
                self.segmented("messages", &[("left", "Left"), ("right", "Right")], if t.user_left { "left" } else { "right" }, cx, |this, v, w, cx| {
                    this.edit_ui(|f| Self::set_in(f, "transcript", "user", Some(json!(v))), w, cx)
                }),
            ))
            .child(self.setting_row(
                "Thinking",
                "",
                self.segmented("thoughts", &[("shown", "Show"), ("hidden", "Hide")], if t.thoughts == Show::Hidden { "hidden" } else { "shown" }, cx, |this, v, w, cx| {
                    this.edit_ui(|f| Self::set_in(f, "transcript", "thoughts", Some(json!(v))), w, cx)
                }),
            ))
            .child(self.setting_row(
                "Tool calls",
                "",
                self.segmented(
                    "tools",
                    &[("shown", "All"), ("failed", "Failures"), ("hidden", "None")],
                    match t.tools {
                        Show::Shown => "shown",
                        Show::Failed => "failed",
                        Show::Hidden => "hidden",
                    },
                    cx,
                    |this, v, w, cx| this.edit_ui(|f| Self::set_in(f, "transcript", "tools", Some(json!(v))), w, cx),
                ),
            ))
            .child(self.setting_row(
                "Activity graphs",
                "",
                {
                    let me = cx.entity().downgrade();
                    Switch::new("activity-graphs").checked(self.sessions_trace).on_click(move |on, window, cx| {
                        let on = *on;
                        let _ = me.update(cx, |this, cx| this.edit_ui(|f| Self::set_in(f, "sessions", "trace", Some(json!(on))), window, cx));
                    })
                },
            ));

        let check = match (&self.ui_error, self.ui.freestyle) {
            (Some(_), _) => ("Has a mistake, so the last layout that loaded is showing.", p.failed),
            (None, true) => ("", p.secondary),
            (None, false) if !self.ui.report.warnings.is_empty() => ("Has warnings, listed in ui/check.txt.", p.blocked),
            (None, false) => ("", p.secondary),
        };
        let customize_rows = v_flex()
            .child(self.setting_row(
                "Interface file",
                if check.0.is_empty() { "ui.json" } else { check.0 },
                theme::button(&p, "settings-open-file", "Open in editor", None, theme::ButtonKind::Secondary).test_support().on_click(cx.listener(|this, _, _, cx| this.open_ui_file(cx))),
            ))
            .child(self.setting_row("Exact colors and sizes", "The file is used as written, even where text gets hard to read.", {
                let me = cx.entity().downgrade();
                Switch::new("freestyle").checked(self.ui.freestyle).on_click(move |on, window, cx| {
                    let on = *on;
                    let _ = me.update(cx, |this, cx| {
                        this.edit_ui(
                            |f| {
                                if on {
                                    f.insert("freestyle".into(), json!(true));
                                } else {
                                    f.remove("freestyle");
                                }
                            },
                            window,
                            cx,
                        )
                    });
                })
            }))
            .child(self.picture_row(
                "Layout",
                "",
                self.pictures(
                    "layout",
                    &[("default", "Studio", pic_studio), ("focus", "Focus", pic_focus), ("tiles", "Tiles", pic_tiles), ("rail", "Rail", pic_rail)],
                    self.current_layout().unwrap_or(""),
                    cx,
                    |this, v, w, cx| {
                        if let Err(e) = this.exec("layout.use", &json!({"name": v}), w, cx) {
                            this.error = Some(e);
                        }
                    },
                ),
            ))
            .child(self.setting_row(
                "Panes",
                "",
                theme::button(&p, "settings-reset-layout", "Reset panes", None, theme::when(own_layout, theme::ButtonKind::Secondary)).test_support().when(own_layout, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.edit_ui(
                            |f| {
                                f.remove("root");
                                f.remove("preset");
                            },
                            window,
                            cx,
                        )
                    }))
                }),
            ))
            .child(self.setting_row(
                "All interface settings",
                if self.confirm_reset { "Deletes ui.json. Chats, keys and your profile stay." } else { "Theme, layout, chat and terminal" },
                theme::button(&p, "settings-reset", if self.confirm_reset { "Click again to reset" } else { "Reset all" }, None, if self.confirm_reset { theme::ButtonKind::Danger } else { theme::ButtonKind::Secondary }).test_support().on_click(cx.listener(|this, _, window, cx| this.reset_ui(window, cx))),
            ));

        let agent_tools = self.daemon_settings.as_ref().map(|d| d.agent_tools);
        let agents_rows = v_flex().child(self.setting_row(
            "Agents can use tessel",
            match agent_tools {
                Some(_) => "They can arrange this window and draw in the chat.",
                None => "Restart the daemon to use this.",
            },
            {
                let me = cx.entity().downgrade();
                Switch::new("agent-tools").checked(agent_tools.unwrap_or(false)).disabled(agent_tools.is_none()).on_click(move |on, window, cx| {
                    let on = *on;
                    let _ = me.update(cx, |this, cx| {
                        if let Err(e) = this.exec("daemon.set", &json!({"agent_tools": on}), window, cx) {
                            this.error = Some(e);
                        }
                    });
                })
            },
        ));

        let comments = self.daemon_settings.as_ref().map(|d| !d.no_comments);
        let agents_rows = agents_rows.child(self.setting_row(
            "Agents write code comments",
            match comments {
                Some(true) => "",
                Some(false) => "",
                None => "Restart the daemon to use this.",
            },
            {
                let me = cx.entity().downgrade();
                Switch::new("agent-comments").checked(comments.unwrap_or(true)).disabled(comments.is_none()).on_click(move |on, window, cx| {
                    let on = *on;
                    let _ = me.update(cx, |this, cx| {
                        if let Err(e) = this.exec("daemon.set", &json!({"no_comments": !on}), window, cx) {
                            this.error = Some(e);
                        }
                    });
                })
            },
        ));

        let agents_rows = agents_rows.child(self.setting_row("Factory", "Tasks and goals, built and checked on their own.", {
            let me = cx.entity().downgrade();
            Switch::new("factory").checked(self.factory_on()).on_click(move |on, window, cx| {
                let on = *on;
                let _ = me.update(cx, |this, cx| {
                    if let Err(e) = this.exec("app.factory", &json!({"on": on}), window, cx) {
                        this.error = Some(e);
                    }
                });
            })
        }));

        let current = self.settings_section;
        let scripts_title = self.model.open_summary().map_or_else(|| "Scripts".to_owned(), |s| format!("Scripts for {}", crate::model::project_name(s)));
        let (title, rows) = match current {
            "conversation" => ("Chat", conversation_rows),
            "agents" => (
                "Agents",
                v_flex()
                    .gap(theme::z(12.))
                    .child(super::cards::frame(&p).child(super::cards::rows(agents_rows)))
                    .child(self.agents_profile(cx))
                    .child(self.allowed_card(cx)),
            ),
            "notifications" => ("Notifications", self.notify_page(cx)),
            "shortcuts" => ("Shortcuts", self.shortcuts_page(cx)),
            "models" => ("Models", v_flex().child(self.models_settings(cx))),
            "terminal" => ("Terminal", self.terminal_settings(cx)),
            "scripts" => (scripts_title.as_str(), self.scripts_settings(cx)),
            "hosts" => ("Hosts", self.hosts_settings(cx)),
            "keys" => ("Keys", self.keys_settings(cx)),
            "design" => ("App designs", self.designs_settings(cx)),
            "you" => ("You", self.profile_settings(cx)),
            "connections" => ("Connections", self.connections_settings(cx)),
            "usage" => ("Usage", self.usage_page()),
            "factory" => ("Factory", self.factory_settings(cx)),
            "customize" => ("Customize", customize_rows),
            _ => ("Appearance", appearance_rows),
        };
        let title_end = match current {
            "scripts" => self.scripts_actions(cx),
            "hosts" => vec![super::cards::add_button(&p, "host-add-open", "Add").on_click(cx.listener(|this, _, window, cx| this.setup_flow_new(window, cx))).into_any_element()],
            "keys" => self.keys_actions(cx),
            "design" => self.designs_actions(cx),
            "connections" => self.connections_actions(cx),
            _ => Vec::new(),
        };
        let mut rail = v_flex().w(px(180.)).flex_shrink_0().p_2().gap(px(2.)).border_r_1().border_color(p.separator);
        for (id, name, icon) in SECTIONS {
            if matches!(id, "factory" | "design") && !self.factory_on() {
                continue;
            }
            let on = id == current;
            rail = rail.child(
                h_flex()
                    .id(SharedString::from(format!("settings-tab-{id}")))
                    .when(matches!(id, "models" | "hosts"), |d| d.mt(px(12.)))
                    .test_support()
                    .aria_label(SharedString::from(name))
                    .h(px(30.))
                    .px_2()
                    .gap_2()
                    .rounded(px(theme::R_TILE))
                    .set(Type::Body)
                    .when(on, |d| d.bg(p.selection).text_color(p.label))
                    .when(!on, |d| d.text_color(p.secondary).hover(|d| d.bg(p.hover).text_color(p.label)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings_section = id;
                        this.settings_adding = None;
                        this.confirm_reset = false;
                        this.settings_asks();
                        cx.notify();
                    }))
                    .child(Icon::empty().path(icon).small())
                    .child(name),
            );
        }

        div()
            .id("settings-layer")
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.settings_focus)
            .key_context("Settings")
            .on_action(cx.listener(|this, _: &crate::CloseSettings, _, cx| this.close_settings(cx)))
            .when(!self.ui.theme.glass.unwrap_or(false), |d| d.bg(gpui_kit::black().opacity(if p.dark { 0.45 } else { 0.18 })))
            .when(crate::glass::liquid(), |d| d.child(super::glass_float(0.)))
            .on_click(cx.listener(|this, _, _, cx| this.close_settings(cx)))
            .flex()
            .items_center()
            .justify_center()
            .child(
                v_flex()
                    .id("settings-page")
                    .test_support()
                    .aria_label("Settings")
                    .w(px(760.))
                    .max_w(relative(0.92))
                    .h(relative(0.8))
                    .max_h(px(760.))
                    .rounded(px(theme::R_PANEL))
                    .border_1()
                    .border_color(p.separator)
                    // liquid glass, the window bending through it; else solid.
                    .when(!crate::glass::liquid(), |d| d.bg(p.raised).shadow_lg())
                    .when(crate::glass::liquid(), |d| d.relative().child(super::glass_float(theme::R_PANEL)).child(super::glass_veil(theme::R_PANEL, &p)))
                    .overflow_hidden()
                    // clicks inside the sheet stay inside it.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        super::cards::dialog_head(
                            &p,
                            "Settings",
                            Some(Button::new("settings-close").ghost().small().icon(Icon::empty().path("icons/x.svg")).tooltip("Close").on_click(cx.listener(|this, _, _, cx| this.close_settings(cx))).into_any_element()),
                        ),
                    )
                    .children(self.notice_at(super::notice::Home::Settings, cx).map(|d| d.pb(theme::z(12.)).border_b_1().border_color(p.separator)))
                    .child(
                        h_flex().flex_1().min_h_0().items_start().child(rail.h_full()).child(
                            v_flex()
                                .id("settings-body")
                                .test_support()
                                .flex_1()
                                .h_full()
                                .min_w_0()
                                .overflow_y_scroll()
                                .p_4()
                                .gap_2()
                                // a scrolling column: what's in it keeps its height, or it would
                                // squeeze into the window and clip instead of scrolling.
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .h(theme::z(28.))
                                        .mt(theme::z(-4.))
                                        .px(theme::z(17.))
                                        .child(div().flex_1().min_w_0().set(Type::Headline).child(title.to_owned()))
                                        .when(!title_end.is_empty(), |d| d.child(h_flex().flex_shrink_0().gap(theme::z(8.)).mr(theme::z(-17.)).children(title_end))),
                                )
                                // a page that lays out cards of its own (hosts) gets no card around it.
                                .child(if matches!(current, "hosts" | "connections" | "scripts" | "you" | "keys" | "design" | "factory" | "agents" | "notifications" | "shortcuts" | "usage") {
                                    div().flex_shrink_0().child(rows).into_any_element()
                                } else {
                                    super::cards::frame(&p).child(super::cards::rows(rows)).into_any_element()
                                }),
                        ),
                    ),
            )
    }

    /// one setting: what it is (and, quietly, what it does) on the left, the control on the right.
    /// the terminal's look: its font (the code font), size and colours.
    fn terminal_settings(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.ui.theme;
        let size = t.term_size.unwrap_or(13.0);
        let size_name = match size as i32 {
            11 => "11",
            12 => "12",
            14 => "14",
            16 => "16",
            _ => "13",
        };
        let colors = t.term_colors.clone().unwrap_or_else(|| "theme".into());
        let colors: &'static str = match colors.as_str() {
            "ink" => "ink",
            "paper" => "paper",
            "midnight" => "midnight",
            _ => "theme",
        };
        v_flex()
            .child(self.setting_row("Font", "Also used for code", self.font_picker("mono-pick", t.mono.clone().unwrap_or_else(|| crate::theme::MONO.to_owned()), false, cx)))
            .child(self.setting_row(
                "Size",
                "",
                self.segmented("terminal-size", &[("11", "11"), ("12", "12"), ("13", "13"), ("14", "14"), ("16", "16")], size_name, cx, |this, v, w, cx| {
                    this.run_key("terminal.look", json!({"size": v.parse::<f64>().unwrap_or(13.0)}), w, cx);
                }),
            ))
            .child(self.setting_row(
                "Colors",
                "",
                self.segmented("terminal-colors", &[("theme", "Theme"), ("ink", "Ink"), ("paper", "Paper"), ("midnight", "Midnight")], colors, cx, |this, v, w, cx| {
                    this.run_key("terminal.look", json!({"colors": v}), w, cx);
                }),
            ))
    }

    fn factory_settings(&self, cx: &mut Context<Self>) -> Div {
        use super::cards::*;
        let p = self.palette.get();
        let page = v_flex().gap(theme::z(12.));
        let Some(d) = self.daemon_settings.clone() else {
            return page.child(empty(&p, "Restart the daemon to use these."));
        };
        type Set = std::rc::Rc<dyn Fn(&str) -> Value>;
        let choice = |key: &'static str, current: &str, options: &[(&'static str, String)], wide: bool, set: Set, cx: &mut Context<Self>| {
            let mut tray = theme::tray(&p).when(wide, |d| d.w_full());
            for (value, label) in options.iter().cloned() {
                let set = set.clone();
                tray = tray.child(theme::segment(&p, SharedString::from(format!("{key}-{value}")), label, current == value).test_support().when(wide, |d| d.flex_1().justify_center()).on_click(cx.listener(move |this, _, window, cx| {
                    if let Err(e) = this.exec("daemon.set", &set(value), window, cx) {
                        this.error = Some(e);
                    }
                })));
            }
            tray
        };
        let words = |options: &[(&'static str, &str)]| options.iter().map(|(v, l)| (*v, (*l).to_owned())).collect::<Vec<_>>();

        let mut levels = words(&[("me", "Everything"), ("agent", "Big decisions"), ("ui", "Design only"), ("full", "Nothing")]);
        let level = match d.autonomy.as_str() {
            "custom" if d.bother.trim().is_empty() => "agent",
            known @ ("me" | "ui" | "full" | "custom") => known,
            _ => "agent",
        };
        let about = match level {
            "me" => "Finished work waits for you to approve it.".to_owned(),
            "ui" => "How something looks or reads. It decides the rest.".to_owned(),
            "full" => "It decides everything itself.".to_owned(),
            "custom" => format!("Only when {}.", d.bother.trim().trim_end_matches('.')),
            _ => "Product choices, risks and unclear tasks.".to_owned(),
        };
        if level == "custom" {
            levels.push(("custom", "Your rule".to_owned()));
        }
        let interrupt = v_flex()
            .mx(theme::z(16.))
            .py(theme::z(12.))
            .gap(theme::z(10.))
            .border_t_1()
            .border_color(p.separator)
            .child(v_flex().gap(px(2.)).child(div().set(Type::Body).child("Interrupt me for")).child(div().set(Type::Subheadline).text_color(p.secondary).child(about)))
            .child(choice("autonomy", level, &levels, true, std::rc::Rc::new(|v: &str| if v == "custom" { json!({}) } else { json!({"autonomy": v}) }), cx));
        let decisions = card(&p, "factory-decisions", "Decisions", vec![]).child(rows(v_flex().child(interrupt).child(self.setting_row(
            "When work is done",
            "",
            self.finish_menu(
                "set-land",
                match d.land.as_str() {
                    "pr" if d.auto_merge => "merge",
                    "pr" => "open",
                    l => l,
                },
                &["open", "merge", "main", "keep"],
                Some(180.),
                std::rc::Rc::new(|this: &mut Shell, land: &str, window: &mut Window, cx: &mut Context<Shell>| {
                    let patch = match land {
                        "merge" => json!({"land": "pr", "auto_merge": true}),
                        "open" => json!({"land": "open", "auto_merge": false}),
                        l => json!({"land": l}),
                    };
                    if let Err(e) = this.exec("daemon.set", &patch, window, cx) {
                        this.error = Some(e);
                    }
                }),
                cx,
            ),
        ))));

        let named = |value: &str, fallback: &str| {
            let label = match self.models.iter().find(|m| m.value == value || m.id == value) {
                Some(m) if m.name.chars().any(|c| c.is_ascii_digit()) => m.name.clone(),
                Some(m) if !m.id.is_empty() => model_name(&m.id),
                _ if value.starts_with("claude-") => model_name(value),
                _ => fallback.to_owned(),
            };
            (value.to_owned(), label)
        };
        let known = [named("haiku", "Haiku"), named(tessel_proto::MEDIUM, "Sonnet"), named(tessel_proto::CODING, "Opus"), named(tessel_proto::TOUGH, "Fable")];
        let mut models = v_flex();
        for ((job, name, _), id) in tessel_proto::ROLES.into_iter().zip(role_menus()) {
            let current = d.role(job);
            let mut options: Vec<(String, String)> = Vec::new();
            if job == "check" {
                options.push(("auto".to_owned(), "Automatic".to_owned()));
            }
            options.extend(known.iter().cloned());
            let same = |v: &str| self.models.iter().any(|m| (m.value == v || m.id == v) && (m.value == current || m.id == current));
            let listed = options.iter().find(|(v, _)| *v == current).or_else(|| options.iter().find(|(v, _)| same(v))).cloned();
            let (current, label) = listed.unwrap_or_else(|| {
                let own = (current.clone(), model_name(&current));
                options.push(own.clone());
                own
            });
            let roles = d.roles.clone();
            let menu = self.select(
                super::select::Select { id: id.into(), label, options, current, width: Some(180.), height: theme::CONTROL_H, up: false },
                std::rc::Rc::new(move |this: &mut Shell, model: &str, window: &mut Window, cx: &mut Context<Shell>| {
                    let mut roles = roles.clone();
                    roles.insert(job.to_owned(), model.to_owned());
                    if let Err(e) = this.exec("daemon.set", &json!({"roles": roles}), window, cx) {
                        this.error = Some(e);
                    }
                }),
                cx,
            );
            models = models.child(self.setting_row(name, "", menu));
        }

        let parallel = d.parallel.map_or_else(|| "auto".to_owned(), |n| n.to_string());
        let cap = d.week_cap.map_or_else(|| "off".to_owned(), |c| c.to_string());
        let mut caps = words(&[("40", "40%"), ("60", "60%"), ("80", "80%"), ("off", "All")]);
        let mut chosen = cap.as_str();
        if !caps.iter().any(|(v, _)| *v == cap) {
            caps.insert(0, ("own", format!("{cap}%")));
            chosen = "own";
        }
        let models = card(&p, "factory-models", "Models", vec![]).child(rows(models));
        let limits = v_flex()
            .child(self.setting_row(
                "Tasks at once",
                "",
                choice("parallel", &parallel, &words(&[("auto", "Auto"), ("1", "1"), ("2", "2"), ("3", "3"), ("4", "4"), ("6", "6"), ("8", "8")]), false, std::rc::Rc::new(|v: &str| json!({"parallel": v.parse::<u32>().ok()})), cx),
            ))
            .child(self.setting_row(
                "Cap on the weekly limit",
                "",
                choice("week-cap", chosen, &caps, false, std::rc::Rc::new(|v: &str| if v == "own" { json!({}) } else { json!({"week_cap": v.parse::<u32>().ok()}) }), cx),
            ));
        page.child(decisions).child(models).child(card(&p, "factory-limits", "Limits", vec![]).child(rows(limits))).child(self.format_card(cx))
    }

    pub(crate) fn finish_menu(&self, id: impl Into<SharedString>, land: &str, offers: &[&str], width: Option<f32>, pick: super::select::Pick, cx: &mut Context<Self>) -> AnyElement {
        let mut options: Vec<(String, String)> = offers.iter().map(|l| ((*l).to_owned(), tessel_proto::task::land_word(l))).collect();
        if !offers.contains(&land) {
            options.push((land.to_owned(), tessel_proto::task::land_word(land)));
        }
        let height = if width.is_some() { theme::CONTROL_H } else { 24. };
        self.select(super::select::Select { id: id.into(), label: tessel_proto::task::land_word(land), options, current: land.to_owned(), width, height, up: false }, pick, cx)
    }

    pub(crate) fn setting_row(&self, label: impl Into<SharedString>, hint: impl Into<SharedString>, control: impl IntoElement) -> Div {
        let p = self.palette.get();
        let (label, hint) = (label.into(), hint.into());
        h_flex()
            .min_h(theme::z(48.))
            .mx(theme::z(16.))
            .py(theme::z(8.))
            .gap(theme::z(16.))
            .border_t_1()
            .border_color(p.separator)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().set(Type::Body).child(label))
                    .when(!hint.is_empty(), |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child(hint))),
            )
            .child(div().flex_shrink_0().child(control))
    }

    /// a setting whose options are easier seen than said: a row with its name
    /// and hint above, and below it a small picture of each option.
    fn picture_row(&self, label: &'static str, hint: &'static str, pictures: impl IntoElement) -> Div {
        let p = self.palette.get();
        v_flex()
            .mx(theme::z(16.))
            .py(theme::z(12.))
            .gap(theme::z(12.))
            .border_t_1()
            .border_color(p.separator)
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(div().set(Type::Body).child(label))
                    .when(!hint.is_empty(), |d| d.child(div().set(Type::Subheadline).text_color(p.secondary).child(hint))),
            )
            .child(pictures)
    }

    /// the options as pictures, the chosen one ringed in the accent.
    fn pictures(
        &self,
        name: &'static str,
        options: &[(&'static str, &'static str, Picture)],
        selected: &str,
        cx: &mut Context<Self>,
        pick: fn(&mut Shell, &'static str, &mut Window, &mut Context<Shell>),
    ) -> impl IntoElement {
        let p = self.palette.get();
        let mut grid = Self::option_grid();
        for (value, label, picture) in options.iter().copied() {
            let on = value == selected;
            grid = grid.child(
                self.option_tile(SharedString::from(format!("{name}-{value}")), label, on, picture(&p))
                    .aria_label(SharedString::from(format!("{label}{}", if on { ", selected" } else { "" })))
                    .on_click(cx.listener(move |this, _, window, cx| pick(this, value, window, cx))),
            );
        }
        grid
    }

    pub(crate) fn option_grid() -> Div {
        div().grid().grid_cols(4).gap_x(theme::z(2.)).gap_y(theme::z(10.)).mx(theme::z(-OPTION_RING))
    }

    pub(crate) fn option_tile(&self, id: SharedString, label: impl Into<SharedString>, on: bool, picture: impl IntoElement) -> Observed<Stateful<Div>> {
        let p = self.palette.get();
        v_flex()
            .id(id)
            .test_support()
            .min_w_0()
            .gap(theme::z(4.))
            .cursor_pointer()
            .child(
                div()
                    .p(theme::z(OPTION_RING - 2.))
                    .rounded(theme::z(TILE_R))
                    .border_2()
                    .border_color(if on { p.accent } else { gpui_kit::transparent_black() })
                    .child(div().w_full().h(theme::z(PICTURE_H)).rounded(theme::z(theme::R_CARD)).overflow_hidden().border_1().border_color(p.separator).child(picture)),
            )
            .child(div().px(theme::z(OPTION_RING)).set(Type::Callout).font_weight(if on { FontWeight::MEDIUM } else { FontWeight::NORMAL }).text_color(if on { p.label } else { p.secondary }).truncate().child(label.into()))
    }

    /// one of a few: a sunken tray with the chosen option raised in it.
    pub(crate) fn segmented(
        &self,
        name: &'static str,
        options: &[(&'static str, &'static str)],
        selected: &str,
        cx: &mut Context<Self>,
        pick: fn(&mut Shell, &'static str, &mut Window, &mut Context<Shell>),
    ) -> impl IntoElement {
        let p = self.palette.get();
        let mut tray = theme::tray(&p);
        for (value, label) in options.iter().copied() {
            let on = value == selected;
            tray = tray.child(
                theme::segment(&p, SharedString::from(format!("{name}-{value}")), label, on)
                    .test_support()
                    .aria_label(SharedString::from(format!("{label}{}", if on { ", selected" } else { "" })))
                    .on_click(cx.listener(move |this, _, window, cx| pick(this, value, window, cx))),
            );
        }
        tray
    }

    fn swatches(&self, selected: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let mut row = h_flex().gap_2();
        for (id, name, hex) in ACCENTS {
            let on = id == selected;
            // the theme's own accent, before any accent was picked.
            let own = crate::ui::ThemeSpec { base: self.ui.theme.base, ..Default::default() }.palette(p.dark).accent;
            let color = hex.and_then(crate::ui::hex).unwrap_or(own);
            row = row.child(
                div()
                    .id(SharedString::from(format!("accent-{id}")))
                    .test_support()
                    .aria_label(SharedString::from(format!("{name} accent{}", if on { ", selected" } else { "" })))
                    .size(px(22.))
                    .rounded_full()
                    .p(px(3.))
                    .border_2()
                    .border_color(if on { color } else { gpui_kit::transparent_black() })
                    .on_click(cx.listener(move |this, _, window, cx| this.set_accent(hex.map(str::to_owned), window, cx)))
                    .child(div().size_full().rounded_full().bg(color).when(hex.is_none(), |d| d.border_1().border_color(p.separator))),
            );
        }
        row
    }
}

pub(crate) const PICTURE_R: f32 = theme::R_CARD - 1.;
const PICTURE_W: f32 = 118.;
const PICTURE_H: f32 = 74.;
const OPTION_RING: f32 = 5.;
pub(crate) const TILE_R: f32 = theme::R_CARD + OPTION_RING - 2.;

/// a small drawing of what a setting does.
type Picture = fn(&theme::Palette) -> Div;

/// a little window: a sidebar on the left and two panes, drawn `how`.
fn mini_window(p: &theme::Palette, frame: Hsla, islands: bool, under: Option<Div>, grain: bool) -> Div {
    let pane = |p: &theme::Palette, last: bool| {
        div().flex_1().h_full().bg(p.window).when(last && !islands, |d| d.rounded_r(px(PICTURE_R))).when(islands, |d| d.rounded(px(4.)).border_1().border_color(p.separator)).child(
            v_flex().p(px(5.)).gap(px(3.)).child(div().w(px(22.)).h(px(3.)).rounded_full().bg(p.tertiary)).child(div().w(px(16.)).h(px(3.)).rounded_full().bg(p.quaternary)),
        )
    };
    let mut body = h_flex().size_full().rounded(px(PICTURE_R)).bg(frame).when(islands, |d| d.p(px(5.)).gap(px(5.))).when(!islands, |d| d.gap(px(1.)));
    body = body
        .child(div().w(px(28.)).h_full().child(v_flex().pt(px(10.)).pl(px(4.)).gap(px(3.)).child(div().w(px(16.)).h(px(3.)).rounded_full().bg(p.tertiary)).child(div().w(px(12.)).h(px(3.)).rounded_full().bg(p.quaternary))))
        .child(pane(p, false))
        .child(pane(p, true));
    let mut room = div().relative().size_full();
    if let Some(under) = under {
        room = room.child(under.absolute().inset_0());
    }
    if grain {
        // a scatter of lighter and darker specks: the cloth, small.
        let mut specks = div().absolute().inset_0();
        for i in 0..90u32 {
            let h = i.wrapping_mul(2_654_435_761);
            let (x, y) = ((h % PICTURE_W as u32) as f32, ((h / 128) % PICTURE_H as u32) as f32);
            if (x < 6. || x > PICTURE_W - 10.) && (y < 6. || y > PICTURE_H - 10.) {
                continue;
            }
            let ink = if h & 1 == 0 { gpui_kit::white().opacity(0.10) } else { gpui_kit::black().opacity(0.18) };
            specks = specks.child(div().absolute().left(px(x)).top(px(y)).size(px(1.5)).bg(ink));
        }
        return room.child(body).child(specks);
    }
    room.child(body)
}

fn mini_lines(p: &theme::Palette, count: usize) -> Div {
    v_flex().gap(px(3.)).children((0..count).map(|i| div().w(px(if i % 2 == 0 { 16. } else { 12. })).h(px(3.)).rounded_full().bg(if i == 0 { p.tertiary } else { p.quaternary })))
}

fn mini_pane(p: &theme::Palette) -> Div {
    div().h_full().bg(p.window).rounded(px(4.)).border_1().border_color(p.separator).p(px(5.))
}

fn mini_layout(p: &theme::Palette, sidebar: bool, panes: Vec<Div>) -> Div {
    h_flex()
        .size_full()
        .rounded(px(PICTURE_R))
        .bg(frame_of(p))
        .p(px(5.))
        .gap(px(5.))
        .when(sidebar, |d| d.child(div().w(px(22.)).flex_shrink_0().h_full().pt(px(5.)).child(mini_lines(p, 4))))
        .children(panes)
}

fn mini_chat(p: &theme::Palette) -> Div {
    mini_pane(p).flex_1().flex().flex_col().child(mini_lines(p, 2)).child(div().flex_1()).child(div().w_full().h(px(12.)).rounded(px(3.)).border_1().border_color(p.quaternary))
}

fn pic_studio(p: &theme::Palette) -> Div {
    mini_layout(p, true, vec![mini_chat(p)])
}

fn pic_focus(p: &theme::Palette) -> Div {
    mini_layout(p, false, vec![mini_chat(p)])
}

fn pic_tiles(p: &theme::Palette) -> Div {
    let side = v_flex().w(px(30.)).flex_shrink_0().h_full().gap(px(5.)).child(mini_pane(p).h_auto().flex_1().child(mini_lines(p, 2))).child(mini_pane(p).h_auto().flex_1().child(mini_lines(p, 2)));
    mini_layout(p, true, vec![mini_chat(p), side])
}

fn pic_rail(p: &theme::Palette) -> Div {
    mini_layout(p, false, vec![mini_pane(p).w(px(30.)).flex_shrink_0().child(mini_lines(p, 4)), mini_chat(p)])
}

fn frame_of(p: &theme::Palette) -> Hsla {
    theme::solid(p.sidebar)
}

fn pic_islands(p: &theme::Palette) -> Div {
    mini_window(p, frame_of(p), true, None, false)
}

fn pic_compact(p: &theme::Palette) -> Div {
    mini_window(p, p.separator, false, None, false)
}

fn pic_solid(p: &theme::Palette) -> Div {
    mini_window(p, frame_of(p), true, None, false)
}

fn pic_glass(p: &theme::Palette) -> Div {
    // the desktop behind, seen through a thin frame.
    let desktop = h_flex()
        .size_full()
        .child(div().flex_1().h_full().rounded_l(px(PICTURE_R)).bg(gpui_kit::rgb(0x4f7fe3)))
        .child(div().flex_1().h_full().bg(gpui_kit::rgb(0xd9541e)))
        .child(div().flex_1().h_full().rounded_r(px(PICTURE_R)).bg(gpui_kit::rgb(0x2a9d9a)));
    mini_window(p, frame_of(p).opacity(0.45), true, Some(desktop), false)
}

fn pic_felt(p: &theme::Palette) -> Div {
    mini_window(p, frame_of(p), true, None, true)
}

impl Shell {
    fn feature_chips(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.get();
        let on: Vec<String> = self.ui.theme.features.clone();
        let mut row = h_flex().flex_wrap().gap(theme::z(8.));
        for (tag, label) in crate::theme::FEATURES {
            let lit = on.iter().any(|f| f == tag);
            let next: Vec<String> = if lit { on.iter().filter(|f| *f != tag).cloned().collect() } else { on.iter().cloned().chain([tag.to_owned()]).collect() };
            row = row.child(
                div()
                    .id(SharedString::from(format!("feature-{tag}")))
                    .test_support()
                    .aria_label(SharedString::from(format!("{label}, {}", if lit { "on" } else { "off" })))
                    .px(theme::z(10.))
                    .h(theme::z(theme::CONTROL_H))
                    .flex()
                    .items_center()
                    .gap(theme::z(8.))
                    .rounded(theme::z(theme::R_CONTROL))
                    .border_1()
                    .border_color(if lit { p.accent } else { p.separator })
                    .text_color(p.label)
                    .hover(|d| d.bg(p.hover))
                    .cursor_pointer()
                    .set(Type::Callout)
                    .font_features(crate::theme::features(&[tag.to_owned()]))
                    .child(
                        div()
                            .size(theme::z(14.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme::z(4.))
                            .border_1()
                            .border_color(if lit { p.accent } else { p.tertiary })
                            .when(lit, |d| d.bg(p.accent).child(Icon::empty().path("icons/check.svg").size(theme::z(10.)).text_color(p.on_accent))),
                    )
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.run_key("theme.features", json!({"features": next}), w, cx);
                    })),
            );
        }
        row
    }

    fn font_picker(&self, id: &'static str, current: String, interface: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        gpui_kit::component::popover::Popover::new(id).rounded(crate::theme::z(crate::theme::R_FLOAT))
            .p_0()
            .anchor(Anchor::TopRight)
            .trigger(
                super::select::face(&self.palette.get(), SharedString::from(format!("{id}-open")), current.clone(), theme::CONTROL_H).w(theme::z(180.)),
            )
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = me.upgrade() else { return div().into_any_element() };
                let p = shell.read(cx).palette.get();
                let names = installed_fonts(cx);
                let mut choices: Vec<(String, String)> = if interface {
                    vec![(crate::theme::DEFAULT_FONT.to_owned(), "Allo Rounded".to_owned()), ("Allo".to_owned(), "Allo".to_owned()), ("system".to_owned(), "System".to_owned())]
                } else {
                    vec![(crate::theme::MONO.to_owned(), crate::theme::MONO.to_owned())]
                };
                choices.extend(names.iter().filter(|n| *n != crate::theme::DEFAULT_FONT && *n != "Allo" && *n != crate::theme::MONO).map(|n| (n.clone(), n.clone())));
                let choices = std::rc::Rc::new(choices);
                let current = current.clone();
                let me = me.clone();
                let rows = uniform_list(SharedString::from(format!("{id}-list")), choices.len(), move |range, _, _| {
                    range
                        .map(|n| {
                            let (value, label) = choices[n].clone();
                            let on = label == current || (value == "system" && current == "System");
                            let (me, popover) = (me.clone(), popover.clone());
                            theme::float_item(&p, SharedString::from(format!("{id}-{n}")), None, label, None, on)
                                .on_click(move |_, window, cx| {
                                    popover.update(cx, |st, cx| st.dismiss(window, cx));
                                    let _ = me.update(cx, |this, cx| {
                                        if interface {
                                            this.run_key("theme.font", json!({"font": value}), window, cx);
                                        } else {
                                            let v = (value != crate::theme::MONO).then(|| json!(value));
                                            this.edit_ui(|f| Self::set_in(f, "theme", "mono", v), window, cx);
                                        }
                                    });
                                })
                                .into_any_element()
                        })
                        .collect()
                })
                .h(theme::z(12. * theme::FLOAT_ITEM_H));
                theme::float_list(&p).w(px(240.)).child(rows).into_any_element()
            })
    }
}

fn installed_fonts(cx: &App) -> std::sync::Arc<Vec<String>> {
    static NAMES: std::sync::OnceLock<std::sync::Arc<Vec<String>>> = std::sync::OnceLock::new();
    NAMES
        .get_or_init(|| {
            let mut names: Vec<String> = cx.text_system().all_font_names().into_iter().filter(|n| !n.starts_with('.')).collect();
            names.sort_by_key(|n| n.to_lowercase());
            names.dedup();
            std::sync::Arc::new(names)
        })
        .clone()
}

fn role_menus() -> impl Iterator<Item = &'static str> {
    static IDS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| tessel_proto::ROLES.iter().map(|(job, ..)| format!("role-{job}")).collect());
    IDS.iter().map(String::as_str)
}

pub(crate) fn model_name(id: &str) -> String {
    let mut parts = id.trim_start_matches("claude-").split('-');
    let family = parts.next().unwrap_or_default();
    let version: Vec<&str> = parts.take_while(|p| p.chars().all(|c| c.is_ascii_digit()) && p.len() <= 2).collect();
    let mut name: String = family.chars().take(1).flat_map(char::to_uppercase).chain(family.chars().skip(1)).collect();
    if !version.is_empty() {
        name.push(' ');
        name.push_str(&version.join("."));
    }
    name
}

#[cfg(test)]
mod model_names {
    #[test]
    fn every_role_has_a_menu() {
        assert_eq!(super::role_menus().count(), tessel_proto::ROLES.len());
    }

    #[test]
    fn a_model_id_reads_as_its_name_and_version() {
        assert_eq!(super::model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(super::model_name("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(super::model_name("claude-haiku-4-5-20251001"), "Haiku 4.5");
    }
}
