//! Measures what playing together costs: bytes a second per player in a few scripted scenes,
//! the server's CPU time while empty and while busy, its memory, and how long an input takes to
//! come back from the server.
//!
//! `cargo run --release --example netbench -- target/release/cavaria-server`
//!
//! The server runs as its own process (so its CPU time and memory can be read with `ps`), with its
//! saves in a scratch folder. Two players join from this process over TCP on 127.0.0.1.
// Byte counts, seconds and tick counts turned into rates for a printout: small and positive.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
use cavaria::net::remote::{self, Remote};
use cavaria::sim::body::DT;
use cavaria::sim::game::Game;
use cavaria::sim::player::Input;
use cavaria::sim::save;
use glam::vec2;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

struct Player {
    net: Remote,
    game: Game,
}

fn main() {
    let bin = std::env::args().nth(1).unwrap_or_else(|| "target/release/cavaria-server".into());
    let secs: f32 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(20.0);
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("netbench");
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    // A world with a raid on its way, for the busy scene.
    let mut g = Game::new(7);
    g.begin_raid();
    save::write_atomic(&data.join("raid.cav"), &save::encode(&g)).unwrap();

    println!("scene      down KB/s  up KB/s  server CPU %");
    let (mut srv, port) = serve(&bin, &data, "world", 7811);
    std::thread::sleep(Duration::from_secs(2));
    let cpu = cpu_over(srv.id(), Duration::from_secs_f32(secs));
    println!("empty              -        -  {cpu:>11.2}   (rss {} KB)", rss(srv.id()));
    let mut ps = vec![join(port, "Ada"), join(port, "Bo")];
    // Settle first: the first changes to each chunk go whole, once.
    play(&mut ps, 300, |_, _, _| Input::default());
    scene("idle", srv.id(), &mut ps, secs, |_, _, _| Input::default());
    scene("walking", srv.id(), &mut ps, secs, walk);
    scene("digging", srv.id(), &mut ps, secs, |_, g, t| {
        let c = g.player.body.center();
        Input {
            main: true,
            main_hit: t.is_multiple_of(20),
            aim: c + vec2(f32::from(g.player.facing), 1.2),
            ..Default::default()
        }
    });
    println!("echo: input to server-confirmed move {:.0} ms", echo(&mut ps));
    println!(
        "corrections: {} for Ada, {} for Bo; ping {:?} ms",
        ps[0].net.corrections,
        ps[1].net.corrections,
        ps[0].net.ping()
    );
    println!("rss with two players: {} KB", rss(srv.id()));
    for n in 2..8 {
        ps.push(join(port, &format!("P{n}")));
    }
    play(&mut ps, 120, |_, _, _| Input::default());
    scene("8 walking", srv.id(), &mut ps, secs, walk);
    println!("rss with eight players: {} KB", rss(srv.id()));
    for p in &mut ps {
        p.net.leave();
    }
    std::thread::sleep(Duration::from_millis(500));
    let cpu = cpu_over(srv.id(), Duration::from_secs_f32(secs));
    println!("empty after        -        -  {cpu:>11.2}   (rss {} KB)", rss(srv.id()));
    let _ = srv.kill();
    let _ = srv.wait();

    let (mut srv, port) = serve(&bin, &data, "raid", 7812);
    std::thread::sleep(Duration::from_secs(1));
    let mut ps = vec![join(port, "Ada"), join(port, "Bo")];
    play(&mut ps, 60, |_, _, _| Input::default());
    scene("raid", srv.id(), &mut ps, secs, |_, _, _| Input::default());
    for p in &mut ps {
        p.net.leave();
    }
    let _ = srv.kill();
    let _ = srv.wait();
    let _ = std::fs::remove_dir_all(&data);
}

fn walk(i: usize, g: &Game, t: u64) -> Input {
    Input {
        x: if (t / 90 + i as u64).is_multiple_of(2) { 1.0 } else { -1.0 },
        jump: t % 70 < 10,
        jump_hit: t.is_multiple_of(70),
        aim: g.player.body.center() + vec2(2.0, 0.0),
        ..Default::default()
    }
}

/// The server process, killed when dropped (also when a scene panics).
struct Srv(Child);
impl Srv {
    fn id(&self) -> u32 {
        self.0.id()
    }
    fn kill(&mut self) -> std::io::Result<()> {
        self.0.kill()
    }
    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.0.wait()
    }
}
impl Drop for Srv {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(bin: &str, data: &Path, world: &str, port: u16) -> (Srv, u16) {
    let child = Command::new(bin)
        .args(["--port", &port.to_string(), "--bind", "127.0.0.1", "--world", world, "--seed", "7"])
        .arg("--data")
        .arg(data)
        .args(["--autosave", "100000"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("server starts");
    let start = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < Duration::from_secs(20), "server never listened");
        std::thread::sleep(Duration::from_millis(50));
    }
    (Srv(child), port)
}

fn join(port: u16, name: &str) -> Player {
    let s = remote::connect(&format!("127.0.0.1:{port}"), name).expect("join");
    Player { net: s.remote, game: s.game }
}

fn ps(pid: u32, field: &str) -> String {
    let o = Command::new("ps").args(["-o", field, "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}
/// CPU seconds used so far, from `ps -o time=` ("M:SS.cc" or "H:MM:SS").
fn cpu_secs(pid: u32) -> f64 {
    let t = ps(pid, "time=");
    t.split(':').fold(0.0, |acc, p| acc * 60.0 + p.parse::<f64>().unwrap_or(0.0))
}
fn rss(pid: u32) -> u64 {
    ps(pid, "rss=").parse().unwrap_or(0)
}
fn cpu_over(pid: u32, d: Duration) -> f64 {
    let c = cpu_secs(pid);
    std::thread::sleep(d);
    (cpu_secs(pid) - c) / d.as_secs_f64() * 100.0
}

type Script = fn(usize, &Game, u64) -> Input;

fn play(ps: &mut [Player], ticks: u64, f: Script) {
    let mut next = Instant::now();
    for t in 0..ticks {
        for (i, p) in ps.iter_mut().enumerate() {
            p.net.poll(&mut p.game);
            p.game.fx.clear();
            let inp = f(i, &p.game, t);
            p.net.input(&mut p.game, &inp, 0);
            assert!(p.net.closed.is_none(), "closed: {:?}", p.net.closed);
        }
        next += Duration::from_secs_f32(DT);
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
}

fn scene(name: &str, pid: u32, ps: &mut [Player], secs: f32, f: Script) {
    let a = &ps[0];
    let (down, up) = (a.net.bytes_in.load(Ordering::Relaxed), a.net.bytes_out.load(Ordering::Relaxed));
    let c = cpu_secs(pid);
    let start = Instant::now();
    play(ps, (secs * 60.0) as u64, f);
    let s = start.elapsed().as_secs_f64();
    let a = &ps[0];
    let down = (a.net.bytes_in.load(Ordering::Relaxed) - down) as f64 / s / 1e3;
    let up = (a.net.bytes_out.load(Ordering::Relaxed) - up) as f64 / s / 1e3;
    let cpu = (cpu_secs(pid) - c) / s * 100.0;
    println!("{name:<10} {down:>9.2} {up:>8.2}  {cpu:>11.2}");
}

/// Milliseconds from starting to walk until the server's copy of us has moved, averaged.
fn echo(ps: &mut [Player]) -> f64 {
    let mut total = 0.0;
    let n = 8;
    for k in 0..n {
        play(ps, 40, |_, _, _| Input::default());
        let from = server_pos(&ps[0]);
        let start = Instant::now();
        let dir = if k % 2 == 0 { 1.0 } else { -1.0 };
        loop {
            for (i, p) in ps.iter_mut().enumerate() {
                let x = if i == 0 { dir } else { 0.0 };
                p.net.input(&mut p.game, &Input { x, ..Default::default() }, 0);
                p.net.poll(&mut p.game);
                p.game.fx.clear();
            }
            if (server_pos(&ps[0]).x - from.x).abs() > 0.001 || start.elapsed() > Duration::from_secs(2) {
                break;
            }
            std::thread::sleep(Duration::from_secs_f32(DT));
        }
        total += start.elapsed().as_secs_f64() * 1e3;
    }
    total / f64::from(n)
}

fn server_pos(p: &Player) -> glam::Vec2 {
    p.net.confirmed().unwrap_or(p.game.player.body.pos)
}
