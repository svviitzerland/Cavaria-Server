//! `cavaria-server --port 7777 --world <name> --seed <n> --data <dir>`
use cavaria_server::{Config, Handle, bot, start};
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
  --visit <address> Start no server: the bots of --bots play on that one
  --for <s>         Stop by itself after this many seconds
  --status [addr]   Ask a server how it is doing (default 127.0.0.1:7777) and exit:
                    0 when it answers, 1 when it does not
  --version         Print the version and exit
  --help            This text

Every option can also be set in the environment, like CAVARIA_WORLD=friends or
CAVARIA_MAX=6. The command line goes first.

While running, type help for the commands: keeper, say, list, save, stop, and every
command of the game without its slash. Ctrl+C or a stop signal saves and stops.";

fn main() {
    // For the tests: a server of a later version, with things no game has heard of yet.
    if std::env::var_os("CAVARIA_TOMORROW").is_some()
        && let Err(e) = cavaria::sim::pack::adopt(&cavaria::sim::pack::of_tomorrow())
    {
        fail(&e);
    }
    let mut cfg = Config::default();
    let mut port = cavaria::net::PORT;
    let mut bind: IpAddr = [0, 0, 0, 0].into();
    let mut bots = 0;
    let mut seed: Option<String> = None;
    let mut visit: Option<String> = None;
    let mut length: Option<Duration> = None;
    let args = options();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if flag == "--help" || flag == "-h" {
            println!("{HELP}");
            return;
        }
        if flag == "--version" {
            println!("{}", cavaria::net::VERSION);
            return;
        }
        if flag == "--status" {
            let here = format!("127.0.0.1:{port}");
            std::process::exit(status(args.get(i + 1).unwrap_or(&here)));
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
            "--visit" => visit = Some(v.clone()),
            "--for" => {
                length = Some(Duration::from_secs(v.parse().unwrap_or_else(|_| fail("--for needs seconds"))));
            }
            _ => fail(&format!("unknown option {flag}; see --help")),
        }
        i += 2;
    }
    if let Some(addr) = visit {
        std::process::exit(bot::visit(&addr, bots.max(1), length.unwrap_or(Duration::from_mins(1))));
    }
    cfg.bind = SocketAddr::new(bind, port);
    cfg.seed = parse_seed(seed.as_deref());
    cfg.max_players = cfg.max_players.max(bots + 1);
    let server = start(cfg).unwrap_or_else(|e| fail(&format!("could not start: {e}")));
    let stop = server.stopper();
    if let Err(e) = ctrlc::set_handler(move || stop.stop()) {
        eprintln!("Ctrl+C will not save first: {e}");
    }
    let here = if bind.is_unspecified() { [127, 0, 0, 1].into() } else { bind };
    run(server, here, bots, length);
}

/// What the environment says and then what was typed, so that what is typed has the last word.
fn options() -> Vec<String> {
    let mut args: Vec<String> = vec![];
    for flag in SETTINGS {
        let name = format!("CAVARIA_{}", flag.trim_start_matches('-').to_uppercase());
        if let Some(v) = std::env::var(name).ok().filter(|v| !v.trim().is_empty()) {
            args.extend([flag.to_string(), v]);
        }
    }
    args.extend(std::env::args().skip(1));
    args
}

/// Runs until the server stops: by a signal, the console, or when its time is up.
fn run(server: Handle, here: IpAddr, bots: usize, length: Option<Duration>) {
    if let Some(d) = length {
        let stop = server.stopper();
        std::thread::spawn(move || {
            std::thread::sleep(d);
            stop.stop();
        });
    }
    let bot_stop = Arc::new(AtomicBool::new(false));
    let local = SocketAddr::new(here, server.addr.port());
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

/// What can be set in the environment too.
const SETTINGS: [&str; 10] = [
    "--port",
    "--bind",
    "--world",
    "--seed",
    "--data",
    "--autosave",
    "--max",
    "--motd",
    "--keepers",
    "--bots",
];

/// Prints how a server is doing, one thing a line, for people and for scripts. The exit code says
/// whether it answered.
fn status(addr: &str) -> i32 {
    match cavaria::net::remote::ask(addr) {
        Ok(a) => {
            let s = &a.status;
            println!("world: {}\nplayers: {}\nmax: {}\nversion: {}", s.name, s.players, s.max, s.version);
            println!("protocol: {}\noldest: {}\nping: {}", s.protocol, a.oldest, a.ping);
            0
        }
        Err(e) => {
            eprintln!("cavaria-server: {e}");
            1
        }
    }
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
