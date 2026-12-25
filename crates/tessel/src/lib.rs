//! tessel: the app. a thin window over the daemon.
//!
//! a library with a small launcher (`main.rs`) so that the ui tests and the
//! benchmark harness can reach the same code the real app runs.

mod back;
pub mod bridge;
pub mod commands;
pub mod drops;
pub mod glass;
pub mod graph;
pub mod model;
pub mod motion;
pub mod pdf;
pub mod rich;
pub mod shell;
pub mod shortcuts;
pub mod layout;
pub mod shots;
#[cfg(test)]
mod shell_tests;
pub mod theme;
pub mod ui;
pub mod webview;

use gpui_kit::*;
use shell::{Launch, Shell};

actions!(
    tessel,
    [
        NewSession,
        ToggleSidebar,
        ToggleInspector,
        ToggleFocusMode,
        ToggleOverview,
        NextAttention,
        StopAgent,
        AllowPending,
        OpenSettings,
        CloseSettings,
        CloseRemark,
        ViewerBack,
        ViewerPrevious,
        ViewerNext,
        ViewerCopy,
        ViewerCloser,
        ViewerFarther,
        ViewerFit,
        ViewerFill,
        PicturePrevious,
        PictureNext,
        CloseSheet,
        ConfirmSheet,
        OpenPalette,
        PaletteClose,
        PaletteUp,
        PaletteDown,
        PaletteScope,
        SplitRight,
        SplitDown,
        NewTerminal,
        ClosePane,
        MaximizePane,
        Favorite1,
        Favorite2,
        Favorite3,
        Favorite4,
        Favorite5,
        NextEffort,
        ToggleFast,
        AttachFiles,
        Quit,
        // only while the overview is up:
        CloseOverview,
        OverviewOpen,
        OverviewLeft,
        OverviewRight,
        OverviewUp,
        OverviewDown
    ]
);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = tessel, no_json)]
pub struct RunCommand(pub usize);

pub fn bind_keys(cx: &mut App) {
    bind_shortcuts(&shortcuts::Shortcuts::default(), cx);
}

pub fn bind_shortcuts(shortcuts: &shortcuts::Shortcuts, cx: &mut App) {
    let others: Vec<KeyBinding> = cx.key_bindings().borrow().bindings().filter(|b| !b.action().name().starts_with("tessel::")).cloned().collect();
    let ours = shortcuts::bindings(shortcuts, cx);
    cx.clear_key_bindings();
    cx.bind_keys(others);
    cx.bind_keys(ours);
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("escape", CloseOverview, Some("Overview")),
        KeyBinding::new("enter", OverviewOpen, Some("Overview")),
        KeyBinding::new("left", OverviewLeft, Some("Overview")),
        KeyBinding::new("right", OverviewRight, Some("Overview")),
        KeyBinding::new("up", OverviewUp, Some("Overview")),
        KeyBinding::new("down", OverviewDown, Some("Overview")),
        KeyBinding::new("escape", PaletteClose, Some("Palette")),
        KeyBinding::new("up", PaletteUp, Some("Palette")),
        KeyBinding::new("down", PaletteDown, Some("Palette")),
        KeyBinding::new("ctrl-p", PaletteUp, Some("Palette")),
        KeyBinding::new("ctrl-n", PaletteDown, Some("Palette")),
        KeyBinding::new("tab", PaletteScope, Some("Palette")),
        KeyBinding::new("escape", CloseSheet, Some("Sheet")),
        KeyBinding::new("cmd-enter", ConfirmSheet, Some("Sheet")),
        KeyBinding::new("escape", CloseSettings, Some("Settings")),
        KeyBinding::new("escape", CloseRemark, Some("Remark")),
        KeyBinding::new("escape", ViewerBack, Some("Viewer")),
        KeyBinding::new("left", ViewerPrevious, Some("Viewer")),
        KeyBinding::new("right", ViewerNext, Some("Viewer")),
        KeyBinding::new("cmd-c", ViewerCopy, Some("Viewer")),
        KeyBinding::new("cmd-=", ViewerCloser, Some("Viewer")),
        KeyBinding::new("cmd-+", ViewerCloser, Some("Viewer")),
        KeyBinding::new("cmd--", ViewerFarther, Some("Viewer")),
        KeyBinding::new("cmd-0", ViewerFit, Some("Viewer")),
        KeyBinding::new("cmd-shift-enter", ViewerFill, Some("Viewer")),
        KeyBinding::new("left", PicturePrevious, Some("Pictures")),
        KeyBinding::new("right", PictureNext, Some("Pictures")),
    ]);
    if cx.get_menus().is_some_and(|m| !m.is_empty()) {
        set_menus(cx);
    }
}

/// every command is in the menu bar, as the mac expects. shortcuts shown in
/// the menus come from the key bindings, so this must run after `bind_keys`.
fn set_menus(cx: &mut App) {
    let menu = |name: &'static str, items: Vec<MenuItem>| Menu { name: name.into(), items, disabled: false };
    cx.set_menus(vec![
        menu("Tessel", vec![MenuItem::action("Settings…", OpenSettings), MenuItem::separator(), MenuItem::action("Quit Tessel", Quit)]),
        menu("File", vec![MenuItem::action("New chat", NewSession)]),
        menu(
            "View",
            vec![
                MenuItem::action("Show or hide sidebar", ToggleSidebar),
                MenuItem::action("Show or hide the side panel", ToggleInspector),
                MenuItem::action("All chats", ToggleOverview),
                MenuItem::separator(),
                MenuItem::action("Focus on this chat", ToggleFocusMode),
                MenuItem::separator(),
                MenuItem::action("Split pane right", SplitRight),
                MenuItem::action("Split pane down", SplitDown),
                MenuItem::action("New terminal", NewTerminal),
                MenuItem::action("Maximize pane", MaximizePane),
                MenuItem::action("Close pane", ClosePane),
                MenuItem::separator(),
                MenuItem::action("Command palette…", OpenPalette),
            ],
        ),
        menu(
            "Chat",
            vec![
                MenuItem::action("Next chat that needs you", NextAttention),
                MenuItem::separator(),
                MenuItem::action("Allow", AllowPending),
                MenuItem::action("Stop the agent", StopAgent),
                MenuItem::separator(),
                MenuItem::action("Starred model 1", Favorite1),
                MenuItem::action("Starred model 2", Favorite2),
                MenuItem::action("Starred model 3", Favorite3),
                MenuItem::action("Starred model 4", Favorite4),
                MenuItem::action("Starred model 5", Favorite5),
                MenuItem::action("Think harder", NextEffort),
                MenuItem::action("Fast mode", ToggleFast),
                MenuItem::separator(),
                MenuItem::action("Attach files…", AttachFiles),
            ],
        ),
    ]);
}

/// route the app-level commands to the window. app-level so they work
/// whatever has keyboard focus, and so their menu items are enabled.
pub fn bind_actions(shell: WeakEntity<Shell>, cx: &mut App) {
    fn on<A: Action>(cx: &mut App, shell: &WeakEntity<Shell>, f: fn(&mut Shell, &mut Context<Shell>)) {
        let shell = shell.clone();
        cx.on_action(move |_: &A, cx| {
            let _ = shell.update(cx, f);
        });
    }
    on::<NewSession>(cx, &shell, Shell::show_new_session);
    on::<ToggleSidebar>(cx, &shell, Shell::toggle_sidebar);
    on::<ToggleInspector>(cx, &shell, Shell::toggle_inspector);
    on::<ToggleFocusMode>(cx, &shell, Shell::toggle_focus_mode);
    on::<ToggleOverview>(cx, &shell, Shell::toggle_overview);
    on::<StopAgent>(cx, &shell, Shell::stop_agent);
    on::<AllowPending>(cx, &shell, Shell::allow_pending);
    on::<OpenSettings>(cx, &shell, Shell::open_settings);
    on::<OpenPalette>(cx, &shell, Shell::open_palette);
    on::<MaximizePane>(cx, &shell, Shell::zoom_focused);
    // splitting and closing panes change ui.json, which needs the window: the
    // window's root handles those (see `Shell::render`).
}

/// the window: a toolbar merged with the title bar, with the close/minimise/zoom
/// buttons inset to sit on its centre line.
pub fn window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1180.), px(780.)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(theme::CONTENT_MIN + 200.), px(420.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Tessel".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(19.), px(19.))),
        }),
        // we draw the title bar, so we move the window; otherwise macos also
        // handles the drag and delays every click in the toolbar.
        app_owns_titlebar_drag: true,
        low_power_frame_interval: None,
        ..Default::default()
    }
}

/// put the layout reference and the shipped presets where an agent (or a
/// person) editing `ui.json` will find them. rewritten every launch, so they
/// always describe the build that is running. best effort: a read-only home
/// costs the docs, not the window.
pub fn write_reference(home: &std::path::Path) {
    let dir = home.join("ui");
    let _ = std::fs::create_dir_all(dir.join("presets"));
    let _ = std::fs::write(dir.join("README.md"), ui::REFERENCE);
    for (name, text) in ui::PRESETS {
        let _ = std::fs::write(dir.join("presets").join(format!("{name}.json")), text);
    }
}

/// open the window and run until quit.
pub fn run(mut launch: Launch) {
    let home = tessel_proto::local::home();
    write_reference(&home);
    launch.ui.get_or_insert_with(|| home.join("ui.json"));
    // the whole lucide catalog, not the kit's default handful: a layout may name any icon.
    #[cfg(feature = "hot")]
    dioxus_devtools::connect_subsecond();
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        #[cfg(feature = "hot")]
        {
            let patched = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = patched.clone();
            subsecond::register_handler(std::sync::Arc::new(move || seen.store(true, std::sync::atomic::Ordering::SeqCst)));
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
                    if patched.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        let _ = cx.update(|cx| cx.refresh_windows());
                    }
                }
            })
            .detach();
        }
        theme::add_fonts(cx);
        bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());

        let (bridge, events) = bridge::start(home.clone());
        let options = window_options(cx);
        let (_, shell) = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Shell::new(bridge, events, launch, window, cx)))
            .expect("failed to open the window");
        bind_actions(shell.downgrade(), cx);
        set_menus(cx);
        cx.activate(true);
    });
}
