//! Stand-in players for trying a server without people: they join over the real protocol, wander,
//! jump over steps and dig what is in front of them.
use cavaria::net::remote;
use cavaria::sim::body::DT;
use cavaria::sim::game::Game;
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
