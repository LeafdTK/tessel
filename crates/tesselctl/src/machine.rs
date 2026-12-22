use anyhow::{Context, bail, ensure};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::Args;

pub const HELP: &str = "\
on a Linux worker:
  tesselctl docker up                       Docker, started and ready to use
  tesselctl cluster up|down                 a real one-node Kubernetes cluster, kubectl pointed at it
  tesselctl screen start [--size 1440x900]  a screen of its own to run and use a native app on
  tesselctl screen run -- COMMAND [ARGS]    start an app on it, and wait for its window
  tesselctl screen shot [PATH] [--all]      a picture of the app (--all: the whole screen), as a PNG:
                                            a point in it is the point to click
  tesselctl screen shot PATH.png --at 1440x900,1100x800
                                            one at each size, as PATH@WIDTH.png
  tesselctl screen windows                  its windows: id, place, size and title
  tesselctl screen click X Y [--right] [--double]
  tesselctl screen move X Y | drag X Y X2 Y2 | scroll X Y LINES
  tesselctl screen type TEXT | key KEYS     keys like ctrl+f, Return or Escape
  tesselctl screen resize WIDTHxHEIGHT      the front window
  tesselctl screen log | stop               what the app printed; stop it all
";

const DOCKER: &str = include_str!("docker.sh");
const OPENBOX: &str = r#"<?xml version="1.0"?><openbox_config xmlns="http://openbox.org/3.4/rc"><focus><focusNew>yes</focusNew></focus><placement><policy>Smart</policy><center>yes</center></placement><applications><application class="*"><decor>no</decor></application></applications></openbox_config>"#;
const CLUSTER: &str = include_str!("cluster.sh");

fn linux() -> anyhow::Result<()> {
    ensure!(cfg!(target_os = "linux"), "this works on a Linux worker, not here");
    Ok(())
}

fn script(what: &str, body: &str) -> anyhow::Result<()> {
    linux()?;
    let ok = Command::new("bash").arg("-c").arg(body).stdin(Stdio::null()).status()?;
    ensure!(ok.success(), "{what} didn't work");
    Ok(())
}

pub fn docker(args: &mut Args) -> anyhow::Result<()> {
    match args.next("up")?.as_str() {
        "up" => script("docker up", DOCKER),
        other => bail!("docker {other}: only up"),
    }
}

pub fn cluster(args: &mut Args) -> anyhow::Result<()> {
    match args.next("up or down")?.as_str() {
        "up" => script("cluster up", &format!("{DOCKER}\n{CLUSTER}")),
        "down" => script("cluster down", "sudo pkill -f '[k]3s server'; sleep 1; sudo pkill -f '[c]ontainerd-shim-runc-v2.*k3s'; echo stopped"),
        other => bail!("cluster {other}: up or down"),
    }
}

fn number(place: &Path) -> u32 {
    10 + place.to_string_lossy().bytes().fold(2_166_136_261u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16_777_619)) % 900
}

struct Screen {
    display: String,
    dir: PathBuf,
}

impl Screen {
    fn here() -> anyhow::Result<Screen> {
        let cwd = std::env::current_dir()?;
        let top = cwd.ancestors().find(|d| d.join(".git").exists()).unwrap_or(&cwd);
        let n = match std::env::var("TESSEL_SCREEN") {
            Ok(n) => n.trim().parse().context("TESSEL_SCREEN is a number")?,
            Err(_) => number(top),
        };
        Ok(Screen { display: format!(":{n}"), dir: std::env::temp_dir().join(format!("tessel-screen-{n}")) })
    }

    fn on(&self) -> bool {
        self.dir.join("size").is_file() && Command::new("xdpyinfo").args(["-display", &self.display]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    fn need(&self) -> anyhow::Result<()> {
        if self.on() { Ok(()) } else { self.start("1440x900") }
    }

    fn start(&self, size: &str) -> anyhow::Result<()> {
        let (w, h) = size.split_once('x').and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))).context("--size is WIDTHxHEIGHT")?;
        if self.on() {
            self.stop();
        }
        std::fs::create_dir_all(&self.dir)?;
        self.leave("xvfb", Command::new("Xvfb").args([&self.display, "-screen", "0", &format!("{w}x{h}x24"), "-dpi", "96", "-nolisten", "tcp"]))?;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            std::fs::write(self.dir.join("size"), size)?;
            if self.on() {
                let rc = self.dir.join("openbox.xml");
                std::fs::write(&rc, OPENBOX)?;
                self.leave("openbox", Command::new("openbox").arg("--config-file").arg(&rc).env("DISPLAY", &self.display))?;
                std::thread::sleep(Duration::from_millis(300));
                return Ok(());
            }
        }
        let _ = std::fs::remove_file(self.dir.join("size"));
        bail!("the screen didn't start: {}", std::fs::read_to_string(self.dir.join("xvfb.log")).unwrap_or_default().trim())
    }

    fn leave(&self, name: &str, cmd: &mut Command) -> anyhow::Result<u32> {
        use std::os::unix::process::CommandExt;
        let log = std::fs::File::create(self.dir.join(format!("{name}.log")))?;
        let child = cmd.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log).process_group(0).spawn().with_context(|| format!("{name} isn't here"))?;
        std::fs::write(self.dir.join(format!("{name}.pid")), child.id().to_string())?;
        Ok(child.id())
    }

    fn stop(&self) {
        for name in ["app", "openbox", "xvfb"] {
            let pid = self.dir.join(format!("{name}.pid"));
            if let Some(p) = std::fs::read_to_string(&pid).ok().and_then(|p| p.trim().parse::<i32>().ok()).filter(|p| *p > 1) {
                unsafe { libc::kill(-p, libc::SIGTERM) };
            }
            let _ = std::fs::remove_file(pid);
        }
        let _ = std::fs::remove_file(self.dir.join("size"));
        std::thread::sleep(Duration::from_millis(400));
    }

    fn x(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = Command::new("xdotool").env("DISPLAY", &self.display).args(args).output().context("xdotool isn't here")?;
        ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    fn windows(&self) -> Vec<Window> {
        let ids = self.x(&["search", "--onlyvisible", "--name", ".+"]).unwrap_or_default();
        ids.lines()
            .filter_map(|id| {
                let shape = self.x(&["getwindowgeometry", "--shell", id]).ok()?;
                let of = |k: &str| shape.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')?.parse::<i32>().ok());
                let w = Window { id: id.to_owned(), x: of("X")?, y: of("Y")?, w: of("WIDTH")?, h: of("HEIGHT")?, title: self.x(&["getwindowname", id]).unwrap_or_default() };
                (w.w > 20 && w.h > 20 && w.title != "Openbox").then_some(w)
            })
            .collect()
    }

    fn run(&self, command: &[String]) -> anyhow::Result<()> {
        ensure!(!command.is_empty(), "screen run -- COMMAND");
        self.need()?;
        let had: Vec<String> = self.windows().into_iter().map(|w| w.id).collect();
        let pid = self.leave("app", Command::new(&command[0]).args(&command[1..]).env("DISPLAY", &self.display).env("ZED_ALLOW_EMULATED_GPU", "1").env_remove("WAYLAND_DISPLAY"))?;
        let log = self.dir.join("app.log");
        for _ in 0..300 {
            std::thread::sleep(Duration::from_millis(200));
            if let Some(w) = self.windows().into_iter().find(|w| !had.contains(&w.id)) {
                std::thread::sleep(Duration::from_millis(700));
                let _ = self.x(&["windowmove", &w.id, "0", "0"]);
                std::thread::sleep(Duration::from_millis(300));
                let w = self.windows().into_iter().find(|n| n.id == w.id).unwrap_or(w);
                println!("{w}\nwhat it prints is in {}", log.display());
                return Ok(());
            }
            let mut code = 0;
            if unsafe { libc::waitpid(pid as i32, &mut code, libc::WNOHANG) } != 0 {
                bail!("it stopped before it showed a window:\n{}", tail(&log));
            }
        }
        bail!("no window after a minute:\n{}", tail(&log))
    }

    fn front(&self) -> Option<Window> {
        self.windows().into_iter().filter(|w| w.x <= 2 && w.y <= 2).max_by_key(|w| w.w * w.h)
    }

    fn size(&self, id: &str, w: i32, h: i32) -> anyhow::Result<()> {
        self.x(&["windowsize", id, &w.to_string(), &h.to_string()])?;
        std::thread::sleep(Duration::from_millis(900));
        Ok(())
    }

    fn at_sizes(&self, to: &Path, sizes: &str) -> anyhow::Result<()> {
        let sizes = sizes.split(',').map(sized).collect::<anyhow::Result<Vec<_>>>()?;
        let was = self.front().context("no app on the screen yet: tesselctl screen run -- COMMAND")?;
        let mut taken = Vec::new();
        for (w, h) in sizes {
            self.size(&was.id, w, h)?;
            let now = self.front().context("the app's window went away")?;
            if (now.w, now.h) != (w, h) {
                println!("asked for {w}x{h}, but the window stayed at {}x{}", now.w, now.h);
            }
            if !taken.contains(&now.w) {
                self.shot(&named(to, now.w), false, None)?;
                taken.push(now.w);
            }
        }
        self.size(&was.id, was.w, was.h)
    }

    fn shot(&self, to: &Path, all: bool, width: Option<u32>) -> anyhow::Result<()> {
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)?;
        }
        let front = self.front();
        let crop: Vec<String> = match front {
            Some(w) if !all => vec!["-crop".into(), format!("{}x{}+0+0", w.w + w.x, w.h + w.y), "+repage".into()],
            _ => Vec::new(),
        };
        let smaller = width.map(|w| ["-resize".to_owned(), format!("{w}x>")]).into_iter().flatten();
        let out = Command::new("import").env("DISPLAY", &self.display).args(["-window", "root"]).args(&crop).args(smaller).arg(to).output().context("imagemagick isn't here")?;
        ensure!(out.status.success() && to.is_file(), "couldn't take it: {}", String::from_utf8_lossy(&out.stderr).trim());
        println!("{}", to.display());
        Ok(())
    }
}

struct Window {
    id: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    title: String,
}

impl std::fmt::Display for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}  at {},{}  {}x{}  {}", self.id, self.x, self.y, self.w, self.h, self.title)
    }
}

fn sized(size: &str) -> anyhow::Result<(i32, i32)> {
    let (w, h) = size.trim().split_once('x').context("a size is WIDTHxHEIGHT")?;
    let n = |s: &str| s.parse::<i32>().ok().filter(|n| *n > 0).with_context(|| format!("{size} isn't a size"));
    Ok((n(w)?, n(h)?))
}

fn named(to: &Path, width: i32) -> PathBuf {
    let stem = to.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "shot".into());
    to.with_file_name(format!("{}@{width}.png", stem.split('@').next().unwrap_or_default()))
}

fn tail(p: &Path) -> String {
    let s = std::fs::read_to_string(p).unwrap_or_default();
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

pub fn screen(args: &mut Args) -> anyhow::Result<()> {
    linux()?;
    let verb = args.next("start, run, shot, windows, click, type, key, scroll, resize, log or stop")?;
    let s = Screen::here()?;
    let settle = || std::thread::sleep(Duration::from_millis(350));
    match verb.as_str() {
        "start" => {
            let size = args.opt("--size")?.unwrap_or_else(|| "1440x900".into());
            s.start(&size)?;
            println!("a {size} screen, DISPLAY={}", s.display);
        }
        "stop" => {
            s.stop();
            println!("stopped");
        }
        "run" => {
            let command: Vec<String> = args.rest.drain(..).skip_while(|a| a == "--").collect();
            s.run(&command)?;
        }
        "log" => println!("{}", tail(&s.dir.join("app.log"))),
        verb => {
            ensure!(s.on(), "no screen here yet: tesselctl screen start");
            let mut n = || -> anyhow::Result<String> { let v = args.next("a number")?; v.parse::<i32>().with_context(|| format!("{v} isn't a number"))?; Ok(v) };
            match verb {
                "windows" => s.windows().iter().for_each(|w| println!("{w}")),
                "shot" => {
                    let all = args.flag("--all");
                    let width = args.opt("--width")?.map(|w| w.parse::<u32>().context("--width is a number")).transpose()?;
                    let sizes = args.opt("--at")?;
                    let to = args.rest.first().map_or_else(|| s.dir.join("shot.png"), PathBuf::from);
                    let to = std::path::absolute(to)?;
                    match sizes {
                        Some(sizes) => s.at_sizes(&to, &sizes)?,
                        None => s.shot(&to, all, width)?,
                    }
                }
                "click" => {
                    let (x, y) = (n()?, n()?);
                    let button = if args.flag("--right") { "3" } else { "1" };
                    let times = if args.flag("--double") { "2" } else { "1" };
                    s.x(&["mousemove", &x, &y])?;
                    std::thread::sleep(Duration::from_millis(80));
                    s.x(&["click", "--repeat", times, "--delay", "90", button])?;
                    settle();
                }
                "move" => {
                    let (x, y) = (n()?, n()?);
                    s.x(&["mousemove", &x, &y])?;
                    settle();
                }
                "drag" => {
                    let (x, y, x2, y2) = (n()?, n()?, n()?, n()?);
                    s.x(&["mousemove", &x, &y, "mousedown", "1"])?;
                    let (fx, fy, tx, ty): (i32, i32, i32, i32) = (x.parse()?, y.parse()?, x2.parse()?, y2.parse()?);
                    for i in 1..=10 {
                        s.x(&["mousemove", &(fx + (tx - fx) * i / 10).to_string(), &(fy + (ty - fy) * i / 10).to_string()])?;
                        std::thread::sleep(Duration::from_millis(16));
                    }
                    s.x(&["mouseup", "1"])?;
                    settle();
                }
                "scroll" => {
                    let (x, y, lines) = (n()?, n()?, n()?.parse::<i32>()?);
                    s.x(&["mousemove", &x, &y, "click", "--repeat", &lines.unsigned_abs().max(1).to_string(), "--delay", "20", if lines < 0 { "4" } else { "5" }])?;
                    settle();
                }
                "type" => {
                    let text = args.next("the text")?;
                    s.x(&["type", "--delay", "12", "--", &text])?;
                    settle();
                }
                "key" => {
                    let keys = args.next("a key, like ctrl+f")?;
                    s.x(&["key", "--clearmodifiers", "--", &keys])?;
                    settle();
                }
                "resize" => {
                    let size = args.next("WIDTHxHEIGHT")?;
                    let (w, h) = size.split_once('x').context("a size is WIDTHxHEIGHT")?;
                    let front = s.x(&["getactivewindow"])?;
                    s.x(&["windowsize", "--sync", &front, w, h])?;
                    settle();
                }
                other => bail!("no screen {other}"),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_named_by_the_width_it_really_has() {
        assert_eq!(sized("1100x800").unwrap(), (1100, 800));
        assert!(sized("1100").is_err() && sized("0x3").is_err());
        assert_eq!(named(Path::new("/s/list.png"), 960), Path::new("/s/list@960.png"));
        assert_eq!(named(Path::new("/s/list@1440.png"), 1100), Path::new("/s/list@1100.png"));
    }

    #[test]
    fn two_workspaces_get_two_screens_and_one_keeps_its_own() {
        let (a, b) = (number(Path::new("/w/ports/t1")), number(Path::new("/w/ports/t2")));
        assert_ne!(a, b);
        assert_eq!(a, number(Path::new("/w/ports/t1")));
        assert!((10..910).contains(&a));
    }
}
