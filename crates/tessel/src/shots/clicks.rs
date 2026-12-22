use super::{SCREENS, Scene, open_scene, settle, shot_size, test_app};
use crate::shell::{INDOORS, OUTSIDE};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, VisualTestAppContext, point, px};
use image::RgbaImage;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

const TILE: u32 = 16;
const QUIET: [&str; 9] = ["stage", "source", "sidebar-divider-grip", "send", "talk-send", "task-draft", "task-start", "file-save", "files-split"];
const BOXED: &str = "TESSEL_CLICKS_BOXED";

const RULES: &str = r#"(version 1)
(allow default)
(deny process-exec*)
(deny network*)
(deny lsopen)
(deny appleevent-send)
(deny mach-lookup (global-name "com.apple.SecurityServer") (global-name "com.apple.securityd.xpc"))
(deny file-write* (subpath (param "HOME")))
(allow process-exec* (literal (param "SELF")))
"#;

pub fn boxed(prefix: &str) -> Result<i32, String> {
    let me = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| e.to_string())?;
    let home = std::env::var("HOME").map_err(|e| e.to_string())?;
    let scratch = std::env::temp_dir().join(format!("tessel-clicks-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let status = std::process::Command::new("/usr/bin/sandbox-exec")
        .args(["-D", &format!("HOME={home}"), "-D", &format!("SELF={}", me.display()), "-p", RULES])
        .arg(&me)
        .args(["--clicks", prefix])
        .env(BOXED, "1")
        .env("TESSEL_HOME", &scratch)
        .status();
    let _ = std::fs::remove_dir_all(&scratch);
    status.map(|s| s.code().unwrap_or(1)).map_err(|e| format!("starting the sandbox: {e}"))
}

pub fn is_boxed() -> bool {
    std::env::var_os(BOXED).is_some()
}

fn sealed() -> Result<(), String> {
    if std::process::Command::new("/usr/bin/true").status().is_ok() {
        return Err("the sandbox isn't on, so nothing was clicked".into());
    }
    let home = std::env::var("HOME").map_err(|e| e.to_string())?;
    let probe = Path::new(&home).join(format!(".tessel-clicks-{}", uuid::Uuid::new_v4()));
    if std::fs::write(&probe, b"").is_ok() {
        let _ = std::fs::remove_file(&probe);
        return Err("the sandbox lets your home folder be written, so nothing was clicked".into());
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct Control {
    path: Vec<String>,
    kind: String,
    label: String,
    at: Point<Pixels>,
    bounds: gpui_kit::Bounds<Pixels>,
    button: bool,
}

fn kind_of(id: &str) -> String {
    id.split(['-', ':', '/', '.']).filter(|w| !w.chars().any(|c| c.is_ascii_digit())).collect::<Vec<_>>().join("-")
}

fn controls(cx: &mut VisualTestAppContext, scene: &Scene) -> Vec<Control> {
    let size = shot_size();
    cx.update_window(scene.window.into(), |_, window, _| {
        let all = window.elements();
        let paths: Vec<Vec<String>> = all.iter().map(|e| e.path().iter().map(ToString::to_string).collect()).collect();
        let layer = paths.iter().flatten().rfind(|p| p.ends_with("-layer")).cloned();
        let mut found: Vec<Control> = Vec::new();
        for (i, e) in all.iter().enumerate() {
            let b = e.bounds();
            let shown = e.visible() && e.disabled() != Some(true) && e.selected() != Some(true) && b.size.width > px(4.) && b.size.height > px(4.);
            if !shown || layer.as_ref().is_some_and(|l| !paths[i].contains(l)) {
                continue;
            }
            let area = |b: &gpui_kit::Bounds<Pixels>| f32::from(b.size.width) * f32::from(b.size.height);
            let mid = b.center();
            let inset = px(6.).min(b.size.width / 3.);
            let spots = [mid, point(b.origin.x + inset, mid.y), point(b.right() - inset, mid.y), point(b.origin.x + b.size.width * 0.25, mid.y), point(b.origin.x + b.size.width * 0.75, mid.y)];
            let free = |at: &Point<Pixels>| {
                at.x > px(0.) && at.y > px(0.) && at.x < size.width && at.y < size.height && !all.iter().enumerate().any(|(j, o)| j != i && o.visible() && o.bounds().contains(at) && area(&o.bounds()) < area(&b))
            };
            let Some(at) = spots.into_iter().find(free) else { continue };
            let Some(id) = paths[i].last() else { continue };
            let role = e.role().map(|r| format!("{r:?}")).unwrap_or_default();
            let types = |j: usize| all[j].role().is_some_and(|r| format!("{r:?}").contains("TextInput"));
            if (id.starts_with("pane-") && id.ends_with("-header")) || QUIET.contains(&id.as_str()) || id.starts_with("send-answers-") || types(i) || (0..all.len()).any(|j| j != i && paths[j].starts_with(&paths[i]) && area(&all[j].bounds()) > area(&b) * 0.4) {
                continue;
            }
            found.push(Control { kind: kind_of(id), label: e.label().unwrap_or_default().to_owned(), at, bounds: b, button: ["Button", "Switch", "CheckBox", "Tab", "Link", "MenuItem", "RadioButton"].contains(&role.as_str()), path: paths[i].clone() });
        }
        found
    })
    .unwrap_or_default()
}

fn point_at(cx: &mut VisualTestAppContext, scene: &Scene, at: Point<Pixels>) {
    let _ = cx.update_window(scene.window.into(), |_, window, cx| {
        window.dispatch_event(MouseMoveEvent { position: at, pressed_button: None, modifiers: Default::default() }.to_platform_input(), cx);
        window.render_frame(cx);
    });
}

fn press(cx: &mut VisualTestAppContext, scene: &Scene, at: Point<Pixels>) {
    let _ = cx.update_window(scene.window.into(), |_, window, cx| {
        window.dispatch_event(MouseDownEvent { button: MouseButton::Left, position: at, modifiers: Default::default(), click_count: 1, first_mouse: false }.to_platform_input(), cx);
        window.render_frame(cx);
        window.dispatch_event(MouseUpEvent { button: MouseButton::Left, position: at, modifiers: Default::default(), click_count: 1 }.to_platform_input(), cx);
        window.render_frame(cx);
    });
}

fn tiles(a: &RgbaImage, b: &RgbaImage) -> BTreeSet<(u32, u32)> {
    let mut out = BTreeSet::new();
    if a.dimensions() != b.dimensions() {
        out.insert((0, 0));
        return out;
    }
    let row = a.width() as usize * 4;
    let tile = TILE as usize * 4;
    for (y, (ra, rb)) in a.as_raw().chunks_exact(row).zip(b.as_raw().chunks_exact(row)).enumerate() {
        if ra == rb {
            continue;
        }
        for (x, (ta, tb)) in ra.chunks(tile).zip(rb.chunks(tile)).enumerate() {
            if ta != tb {
                out.insert((x as u32, y as u32 / TILE));
            }
        }
    }
    out
}

fn spread(moving: &BTreeSet<(u32, u32)>) -> BTreeSet<(u32, u32)> {
    moving.iter().flat_map(|&(x, y)| (0..3).flat_map(move |dx| (0..3).map(move |dy| ((x + dx).saturating_sub(1), (y + dy).saturating_sub(1))))).collect()
}

fn look(cx: &mut VisualTestAppContext, scene: &Scene) -> Result<RgbaImage, String> {
    cx.capture_screenshot(scene.window.into()).map_err(|e| format!("{e:#}"))
}

fn sent(scene: &mut Scene) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    while let Ok(cmd) = scene.cmds.try_recv() {
        out.insert(format!("{cmd:?}").chars().take(80).collect());
    }
    out
}

fn idle(cx: &mut VisualTestAppContext, scene: &Scene, moving: &mut BTreeSet<(u32, u32)>) -> Result<RgbaImage, String> {
    let mut last = look(cx, scene)?;
    for ms in [150, 250, 700] {
        cx.advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
        let next = look(cx, scene)?;
        moving.extend(tiles(&last, &next));
        last = next;
    }
    Ok(last)
}

fn answers(cx: &mut VisualTestAppContext, scene: &mut Scene, c: &Control, moving: &mut BTreeSet<(u32, u32)>) -> Result<Option<String>, String> {
    point_at(cx, scene, c.at);
    settle(cx, &scene.window);
    sent(scene);
    let before = idle(cx, scene, moving)?;
    let usual = sent(scene);
    let clip = cx.read_from_clipboard();
    let ui = std::fs::read(scene.scratch.join("ui.json")).ok();
    let out = OUTSIDE.load(Ordering::Relaxed);
    press(cx, scene, c.at);
    settle(cx, &scene.window);
    if OUTSIDE.load(Ordering::Relaxed) != out {
        return Ok(Some("reached outside".into()));
    }
    if let Some(cmd) = sent(scene).difference(&usual).next() {
        return Ok(Some(cmd.clone()));
    }
    if cx.read_from_clipboard() != clip {
        return Ok(Some("copied".into()));
    }
    if std::fs::read(scene.scratch.join("ui.json")).ok() != ui {
        return Ok(Some("ui.json".into()));
    }
    let after = look(cx, scene)?;
    let still = spread(moving);
    Ok((tiles(&before, &after).difference(&still).count() > 0).then(|| "looks different".into()))
}

pub fn run(prefix: &str) -> Result<usize, String> {
    sealed()?;
    INDOORS.store(true, Ordering::Relaxed);
    let every = std::env::var_os("TESSEL_CLICKS_ALL").is_some();
    let verbose = std::env::var_os("TESSEL_CLICKS_VERBOSE").is_some();
    let mut cx = test_app();
    let mut works: BTreeSet<String> = BTreeSet::new();
    let (mut tried, mut dead) = (0, 0);
    for screen in SCREENS.iter().filter(|s| s.name.starts_with(prefix)) {
        let survey = open_scene(&mut cx, screen, None, false)?;
        let mut moving = BTreeSet::new();
        let away = point(px(1.), px(1.));
        point_at(&mut cx, &survey, away);
        idle(&mut cx, &survey, &mut moving)?;
        std::thread::sleep(Duration::from_millis(1100));
        let mut rest = idle(&mut cx, &survey, &mut moving)?;
        let mut kinds = BTreeSet::new();
        let mut todo = Vec::new();
        for c in controls(&mut cx, &survey) {
            if (!every && works.contains(&c.kind)) || !kinds.insert(c.kind.clone()) {
                continue;
            }
            point_at(&mut cx, &survey, c.at);
            let over = look(&mut cx, &survey)?;
            let still = spread(&moving);
            let scale = over.width() as f32 / f32::from(shot_size().width) / TILE as f32;
            let at = |v: Pixels| (f32::from(v) * scale) as u32;
            let inside = |(x, y): &&(u32, u32)| *x >= at(c.bounds.left()) && *x <= at(c.bounds.right()) && *y >= at(c.bounds.top()) && *y <= at(c.bounds.bottom());
            if c.button || tiles(&rest, &over).difference(&still).any(|t| inside(&t)) {
                todo.push(c);
            }
            point_at(&mut cx, &survey, away);
            rest = look(&mut cx, &survey)?;
        }
        survey.close(&mut cx);
        for c in todo {
            let mut scene = open_scene(&mut cx, screen, None, false)?;
            tried += 1;
            let said = answers(&mut cx, &mut scene, &c, &mut moving)?;
            scene.close(&mut cx);
            let name = c.path.last().cloned().unwrap_or_default();
            match said {
                Some(how) => {
                    if verbose {
                        println!("{}\tok\t{name}\t{}\t{how}", screen.name, c.label);
                    }
                    works.insert(c.kind);
                }
                None => {
                    dead += 1;
                    println!("{}\tdead\t{name}\t{}\t{:.0},{:.0}", screen.name, c.label, f32::from(c.at.x), f32::from(c.at.y));
                }
            }
        }
    }
    eprintln!("{tried} controls clicked, {dead} did nothing");
    Ok(dead)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_control_is_the_same_kind_whatever_it_is_about() {
        assert_eq!(super::kind_of("task-pr-t5e6f"), "task-pr");
        assert_eq!(super::kind_of("session-00000000-0000-0000-0000-000000000001-menu"), "session-menu");
        assert_eq!(super::kind_of("nav-new"), "nav-new");
    }
}
