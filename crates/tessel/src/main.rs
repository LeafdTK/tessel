//! the launcher: read the command line, hand over to the library.

use tessel::shell::Launch;

const HELP: &str = "tessel: the app

  tessel [--open SESSION] [--focus]

  --open SESSION   open this session (any unique prefix of its id) at launch
  --focus          start with the sidebar hidden: only the open session is shown
  --overview       start on the overview of all sessions
  --panel TAB      start with the workspace panel open on changes, files, checks, artifacts or info
  --file PATH      open this file (a path inside the session's folder) in the panel's editor
  --dark, --light  use this appearance instead of following the system
  --ui FILE        draw the window from this layout file instead of ~/.tessel/ui.json
  --check-ui FILE  check a layout file: errors, warnings, values moved onto tessel's scales
  --bench-startup  print the time to the first frame showing sessions, then quit
  --bench-motion   run every transition, print frame times and late frames, then quit
  --bench-term     pour 100 MB through a terminal pane, print throughput and frame times, then quit

keys: ⌘N new session · ⌘J next session that needs you · ⌘↵ allow · ⌘. stop the agent
      ⌥⌘S sidebar · ⌥⌘I inspector · ⇧⌘F focus on this session · ⇧⌘\\ all sessions
env:  TESSEL_HOME which daemon (default ~/.tessel) · TESSEL_DEFAULT_CWD starting folder for new sessions

the window is a layout file, watched while it runs: ~/.tessel/ui.json.
its reference and the shipped presets are in ~/.tessel/ui/.";

fn main() {
    let started = std::time::Instant::now();
    let mut launch = Launch::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--open" => launch.open = args.next(),
            "--focus" => launch.focus = true,
            "--overview" => launch.overview = true,
            "--panel" => launch.panel = args.next(),
            "--file" => launch.file = args.next(),
            "--ui" => launch.ui = args.next().map(std::path::PathBuf::from),
            "--check-ui" => {
                let Some(path) = args.next() else {
                    eprintln!("tessel: --check-ui needs a file");
                    std::process::exit(2);
                };
                let result = std::fs::read_to_string(&path).map_err(|e| format!("couldn't read {path}: {e}")).and_then(|t| tessel::ui::parse(&t));
                print!("{}", tessel::ui::harmony::check_text(&result));
                std::process::exit(if result.is_ok() { 0 } else { 1 });
            }
            "--bench-render" => match tessel::shots::bench_render() {
                Ok(line) => {
                    println!("{line}");
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("tessel: {e}");
                    std::process::exit(1);
                }
            },
            "--bench-scroll" => match tessel::shots::bench_scroll() {
                Ok(line) => {
                    println!("{line}");
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("tessel: {e}");
                    std::process::exit(1);
                }
            },
            "--clicks" => {
                let prefix = args.next().unwrap_or_default();
                let done = if tessel::shots::clicks::is_boxed() { tessel::shots::clicks::run(&prefix).map(|dead| i32::from(dead > 0)) } else { tessel::shots::clicks::boxed(&prefix) };
                std::process::exit(done.unwrap_or_else(|e| {
                    eprintln!("tessel: {e}");
                    1
                }));
            }
            "--shots" => {
                let Some(dir) = args.next() else {
                    eprintln!("tessel: --shots needs a folder");
                    std::process::exit(2);
                };
                let dark = launch.dark == Some(true);
                match tessel::shots::run(std::path::Path::new(&dir), dark) {
                    Ok(saved) => {
                        for p in saved {
                            println!("{}", p.display());
                        }
                        std::process::exit(0);
                    }
                    Err(e) => {
                        eprintln!("tessel: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "--bench-motion" => launch.bench_motion = true,
            "--bench-term" => launch.bench_term = true,
            "--dark" => launch.dark = Some(true),
            "--light" => launch.dark = Some(false),
            "--bench-startup" => launch.bench_from = Some(started),
            "--help" | "-h" => {
                println!("{HELP}");
                return;
            }
            other => {
                eprintln!("tessel: unknown argument {other}\n\n{HELP}");
                std::process::exit(2);
            }
        }
    }
    // a home from before the rename moves first, before anything here can
    // make the new one: the window writes its layout notes there at once.
    if let Err(e) = tessel_proto::local::move_from_photon(&tessel_proto::local::home()) {
        eprintln!("tessel: {e}");
        std::process::exit(1);
    }
    tessel::run(launch);
}
