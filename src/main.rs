//! `cavaria-server --port 7777 --world <name> --seed <n> --data <dir>`
use cavaria_server::{Config, bot, start};
use std::io::BufRead;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const HELP: &str = "\
Cavaria dedicated server

Usage: cavaria-server [options]

  --port <n>        TCP port to listen on (default 7777)
  --bind <ip>       Address to listen on (default 0.0.0.0, every interface)
  --world <name>    World name; the save is <data>/<name>.cav (default world)
  --seed <n|word>   Seed for a new world (default: from the clock)
  --data <dir>      Folder for saves (default ./data)
  --autosave <s>    Seconds between saves (default 120)
  --max <n>         Most players at once (default 8)
  --motd <text>     A line shown in players' server lists
  --keepers <names> Players who may use every command, a comma between them
  --bots <n>        Start n stand-in players that wander and dig
  --help            This text

While running, type help for the commands: keeper, say, list, save, stop, and every
command of the game without its slash. Ctrl+C saves and stops.";

fn main() {
    let mut cfg = Config::default();
    let mut port = cavaria::net::PORT;
    let mut bind: IpAddr = [0, 0, 0, 0].into();
    let mut bots = 0;
    let mut seed: Option<String> = None;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if flag == "--help" || flag == "-h" {
            println!("{HELP}");
            return;
        }
        let Some(v) = args.get(i + 1) else { fail(&format!("{flag} needs a value")) };
        match flag {
            "--port" => port = v.parse().unwrap_or_else(|_| fail("--port needs a number")),
            "--bind" => bind = v.parse().unwrap_or_else(|_| fail("--bind needs an IP address")),
            "--world" => cfg.world = safe_name(v),
            "--seed" => seed = Some(v.clone()),
            "--data" => cfg.data = v.into(),
            "--autosave" => {
                cfg.autosave =
                    Duration::from_secs(v.parse().unwrap_or_else(|_| fail("--autosave needs seconds")));
            }
            "--max" => cfg.max_players = v.parse().unwrap_or_else(|_| fail("--max needs a number")),
            "--motd" => cfg.motd = v.chars().filter(|c| !c.is_control()).take(80).collect(),
            "--keepers" => {
                let name =
                    |n: &str| cavaria::net::check_name(n).unwrap_or_else(|| fail("--keepers needs names"));
                cfg.keepers = v.split(',').filter(|n| !n.trim().is_empty()).map(name).collect();
            }
            "--bots" => bots = v.parse().unwrap_or_else(|_| fail("--bots needs a number")),
            _ => fail(&format!("unknown option {flag}; see --help")),
        }
        i += 2;
    }
    cfg.bind = SocketAddr::new(bind, port);
    cfg.seed = parse_seed(seed.as_deref());
    cfg.max_players = cfg.max_players.max(bots + 1);
    let server = start(cfg).unwrap_or_else(|e| fail(&format!("could not start: {e}")));
    let stop = server.stopper();
    if let Err(e) = ctrlc::set_handler(move || stop.stop()) {
        eprintln!("Ctrl+C will not save first: {e}");
    }
    let bot_stop = Arc::new(AtomicBool::new(false));
    let local =
        SocketAddr::new(if bind.is_unspecified() { [127, 0, 0, 1].into() } else { bind }, server.addr.port());
    let bots: Vec<_> = (0..bots)
        .map(|n| {
            bot::spawn(
                local.to_string(),
                format!("Bot {}", n + 1),
                7 + u32::try_from(n).unwrap_or(0) * 977,
                bot_stop.clone(),
            )
        })
        .collect();
    // Console: one command per line. Stdin closing (a service) is not a reason to stop.
    let console = server.console_sender();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            console.send(&line);
        }
    });
    let stats = server.stats.clone();
    let started = std::time::Instant::now();
    // Sleeps until the server stops (Ctrl+C, a signal, or the stop command).
    server.wait();
    bot_stop.store(true, Ordering::SeqCst);
    for b in bots {
        let _ = b.join();
    }
    let secs = started.elapsed().as_secs_f64().max(1.0);
    #[allow(clippy::cast_precision_loss)] // a byte count shown in MB
    let out = stats.bytes_out.load(Ordering::Relaxed) as f64;
    println!("sent {:.1} MB in all, {:.1} KB/s on average", out / 1e6, out / 1e3 / secs);
}

fn fail(msg: &str) -> ! {
    eprintln!("cavaria-server: {msg}");
    std::process::exit(2)
}

/// World names become file names: letters, digits, dashes and underscores only.
fn safe_name(s: &str) -> String {
    let n: String =
        s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(40).collect();
    if n.is_empty() { fail("--world needs letters or digits") } else { n }
}

/// The same rule as the game: numbers as they are, words hashed, nothing from the clock.
fn parse_seed(s: Option<&str>) -> u64 {
    match s.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| u64::try_from(d.as_nanos() >> 10).unwrap_or(1))
                % 1_000_000_000
        }
        Some(s) => s.parse().unwrap_or_else(|_| {
            s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
        }),
    }
}
