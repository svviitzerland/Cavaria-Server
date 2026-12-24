//! Stand-in players for trying a server without people: they join over the real protocol, wander,
//! jump over steps and dig what is in front of them.
use cavaria::net::remote;
use cavaria::sim::body::DT;
use cavaria::sim::game::{Cmd, Game};
use cavaria::sim::player::Input;
use glam::vec2;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Joins `addr` as `name` and plays until `stop` is set or the server goes away.
pub fn spawn(addr: String, name: String, seed: u32, stop: Arc<AtomicBool>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let (mut link, mut game) = match remote::connect(&addr, &name) {
            Ok(s) => (s.remote, s.game),
            Err(e) => {
                eprintln!("bot {name}: {e}");
                return;
            }
        };
        let mut brain = Brain { rng: seed.max(1), dir: 1.0, until: 0, dig: 0, last_x: 0.0 };
        let mut next = Instant::now();
        while !stop.load(Ordering::SeqCst) && link.closed.is_none() {
            link.poll(&mut game);
            game.fx.clear();
            let input = brain.think(&game);
            link.input(&mut game, &input, 1);
            next += Duration::from_secs_f32(DT);
            if let Some(d) = next.checked_duration_since(Instant::now()) {
                std::thread::sleep(d);
            }
        }
        link.leave();
    })
}

/// Lets `n` stand-ins play on somebody else's server for a while and says how it went: 0 when all
/// of them got in, were moved by the server and stayed to the end. This is how a release is tried
/// against the servers and players of others (scripts/versions.sh).
#[must_use]
pub fn visit(addr: &str, n: usize, time: Duration) -> i32 {
    let guests: Vec<_> = (0..n)
        .map(|k| {
            let (addr, name) = (addr.to_string(), format!("Bot {}", k + 1));
            std::thread::spawn(move || stay(&addr, &name, 7 + u32::try_from(k).unwrap_or(0) * 977, time))
        })
        .collect();
    let mut bad = 0;
    for g in guests {
        match g.join() {
            Ok(Ok(line)) => println!("{line}"),
            Ok(Err(e)) => {
                eprintln!("{e}");
                bad = 1;
            }
            Err(_) => bad = 1,
        }
    }
    bad
}
fn stay(addr: &str, name: &str, seed: u32, time: Duration) -> Result<String, String> {
    let s = remote::connect(addr, name).map_err(|e| format!("{name}: {e}"))?;
    let (mut link, mut game) = (s.remote, s.game);
    let mut brain = Brain { rng: seed, dir: 1.0, until: 0, dig: 0, last_x: 0.0 };
    let (start, mut next, mut news) = (Instant::now(), Instant::now(), 0);
    link.command(Cmd::Say("Hello from another version".into()));
    while start.elapsed() < time {
        news += link.poll(&mut game);
        game.fx.clear();
        if let Some(why) = &link.closed {
            return Err(format!("{name}: {why}"));
        }
        let input = brain.think(&game);
        link.input(&mut game, &input, 1);
        next += Duration::from_secs_f32(DT);
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    link.leave();
    if link.confirmed().is_none() || news < 10 {
        return Err(format!("{name}: got in, and then heard only {news} updates"));
    }
    Ok(format!("{name}: {news} updates, {} Kin, day {}", game.kin.len(), game.day))
}

struct Brain {
    rng: u32,
    dir: f32,
    /// Tick until which the current plan holds.
    until: u64,
    /// Ticks left digging.
    dig: u32,
    last_x: f32,
}
impl Brain {
    fn roll(&mut self, n: u32) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng % n.max(1)
    }
    fn think(&mut self, game: &Game) -> Input {
        let p = &game.player;
        let t = game.tick;
        if t >= self.until {
            self.dir = [-1.0, 0.0, 1.0, 1.0, -1.0][self.roll(5) as usize];
            self.until = t + 60 + u64::from(self.roll(180));
            if self.roll(3) == 0 {
                self.dig = 40 + self.roll(80);
            }
        }
        let c = p.body.center();
        let stuck = self.dir != 0.0 && (p.body.pos.x - self.last_x).abs() < 0.01 && p.body.ground;
        self.last_x = p.body.pos.x;
        let mut i =
            Input { x: self.dir, aim: c + vec2(self.dir.max(0.0) * 2.0 - 1.0, 0.3), ..Default::default() };
        if stuck {
            i.jump = true;
            i.jump_hit = true;
        }
        if self.dig > 0 {
            self.dig -= 1;
            i.x = 0.0;
            i.main = true;
            i.main_hit = self.dig.is_multiple_of(20);
            i.aim = c + vec2(f32::from(p.facing) * 1.0, 0.6);
        }
        i
    }
}
