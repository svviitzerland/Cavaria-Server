//! Several players on the real server, tick by tick: does everybody see the same, and what does it cost?
//! Run by hand with `--ignored --nocapture`: they print what differs and how many bytes go out.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)] // small numbers, to print
#![allow(clippy::too_many_lines, clippy::many_single_char_names)] // each is one story, read top to bottom
use crate::lab::Lab;
use cavaria::net::{self, FULL_EVERY, HEARING, SNAP_EVERY, fx_at};
use cavaria::sim::db::{item, tile, tile_def};
use cavaria::sim::fishing::{Fight, Mood, data};
use cavaria::sim::game::{Cmd, Fx, Game};
use cavaria::sim::inv::Stack;
use cavaria::sim::kin::{Mark, MarkEntry};
use cavaria::sim::nature::Line;
use cavaria::sim::player::Input;
use cavaria::sim::save;
use cavaria::sim::waters::Kind;
use cavaria::sim::world::{H, R};
use glam::{Vec2, vec2};
use std::collections::BTreeMap;

struct Dice(u64);
impl Dice {
    fn u(&mut self) -> u32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 16) as u32
    }
    fn below(&mut self, n: u32) -> u32 {
        self.u() % n.max(1)
    }
    fn f(&mut self) -> f32 {
        self.below(1 << 20) as f32 / (1 << 20) as f32
    }
}

/// Somebody who runs about, digs, chops and hits whatever comes near.
struct Bot {
    dice: Dice,
    way: f32,
    until: u64,
    aim: (f32, f32),
}
impl Bot {
    fn new(seed: u64) -> Bot {
        Bot { dice: Dice(seed), way: 1.0, until: 0, aim: (1.0, 0.0) }
    }
    fn input(&mut self, g: &Game) -> Input {
        if g.tick >= self.until {
            self.way = [-1.0, 1.0, 0.0][self.dice.below(3) as usize];
            self.until = g.tick + 60 + u64::from(self.dice.below(240));
            self.aim =
                [(1.0, 0.0), (1.5, 1.0), (0.0, 1.5), (-1.0, 0.0), (1.2, -1.0)][self.dice.below(5) as usize];
        }
        let c = g.player.body.center();
        let foe = g.mobs.iter().find(|m| m.body.center().distance(c) < 3.0).map(|m| m.body.center());
        Input {
            x: self.way,
            jump: (g.tick / 20).is_multiple_of(3),
            jump_hit: g.tick.is_multiple_of(60),
            main: true,
            main_hit: g.tick.is_multiple_of(30),
            aim: foe.unwrap_or(c + vec2(self.aim.0 * if self.way < 0.0 { -1.0 } else { 1.0 }, self.aim.1)),
            ..Input::default()
        }
    }
}
fn colony(seed: u64, n: usize) -> Game {
    let mut g = Game::new(seed);
    let (hx, hy) = g.world.hearth;
    while g.kin.len() < n {
        let i = g.kin.len() as f32;
        g.spawn_kin(vec2(hx as f32 - 6.0 + i * 0.5, hy as f32 + 1.0));
    }
    for (id, k) in [
        (item::BREAD, 400),
        (item::STEW, 200),
        (item::BERRY, 200),
        (item::WOOD, 300),
        (item::PLANKS, 400),
        (item::STONE, 400),
        (item::COAL, 80),
        (item::COPPER_BAR, 60),
        (item::TORCH, 60),
        (item::ROPE, 40),
        (item::PICK_COPPER, 8),
        (item::AXE_COPPER, 6),
        (item::BLADE_COPPER, 8),
        (item::GARB_HIDE, 10),
        (item::BARLEY, 60),
        (item::LADDER, 60),
    ] {
        g.stores.add(id, k);
    }
    let mut left = n;
    for d in 6..90 {
        for x in [hx + d, hx - d] {
            let y = g.world.surface_at(x) - 1;
            if left > 0 && d % 3 == 0 && g.world.get(x, y) == tile::AIR && g.world.solid(x, y + 1) {
                g.world.set(x, y, tile::BED);
                left -= 1;
            }
        }
    }
    g
}

const SIGHT: Vec2 = Vec2::new(70.0, 46.0);
const NAMES: [&str; 8] = ["Ada", "Bo", "Cy", "Dee", "Eli", "Fay", "Gus", "Hal"];

/// What one screen knows, taken the same way from the server's view of a player and from the player's copy.
/// Of one of the Kin: name, place, task and what else a screen shows.
type Folk = (String, Vec2, String, bool, bool, bool, Vec<u8>, i8);
struct Facts {
    day: u32,
    time: f32,
    season: String,
    air: Vec<f32>,
    light: f32,
    kin: BTreeMap<u32, Folk>,
    mobs: BTreeMap<u32, (u16, Vec2, f32)>,
    drops: Vec<(u16, u32, Vec2)>,
    casts: Vec<(u32, u16, bool, bool)>,
    trees: usize,
    me: (Vec2, f32, f32, Vec<u8>, bool),
    parts: BTreeMap<&'static str, Vec<u8>>,
    /// What the panels say.
    words: BTreeMap<String, String>,
}
fn facts(g: &Game) -> Facts {
    let e = &g.ext;
    let mut parts = BTreeMap::new();
    parts.insert("life.own", net::frame(&e.life.own));
    parts.insert("life.stones", net::frame(&e.life.stones));
    parts.insert("life.records", net::frame(&e.life.records));
    parts.insert("life.ask", net::frame(&e.life.ask));
    parts.insert("life.grudges", net::frame(&e.life.grudges));
    parts.insert("year.snow", net::frame(&e.year.snow));
    parts.insert("year.holes", net::frame(&e.year.holes));
    parts.insert("weather", net::frame(&(e.nature.weather.storm, (e.nature.weather.rain * 20.0) as i32)));
    parts.insert("stores", net::frame(&g.stores));
    parts.insert("marks", net::frame(&g.marks.keys().collect::<Vec<_>>()));
    parts.insert("renown", net::frame(&e.renown));
    parts.insert("mind", net::frame(&e.mind));
    parts.insert("packs", net::frame(&e.packs));
    parts.insert("clans", net::frame(&e.clans));
    parts.insert("places", net::frame(&g.world.places));
    parts.insert("chronicle", net::frame(&g.chronicle.len()));
    parts.insert("raid", net::frame(&(e.raid.is_some(), g.siege.is_some(), g.tide.is_some())));
    Facts {
        day: g.day,
        time: g.time,
        season: format!(
            "{} {:?}",
            g.world.now.title(),
            g.world.now.odd.map(cavaria::sim::season::Odd::label)
        ),
        air: g.world.now.air.to_vec(),
        light: g.daylight(),
        kin: g
            .kin
            .iter()
            .map(|k| {
                let gear = net::frame(&(k.gear.tool, k.gear.weapon, k.gear.garb));
                (
                    k.id,
                    (
                        k.name.clone(),
                        k.body.pos,
                        format!("{:?}", k.task),
                        k.asleep,
                        k.downed > 0.0,
                        k.follow,
                        gear,
                        k.facing,
                    ),
                )
            })
            .collect(),
        mobs: g.mobs.iter().map(|m| (m.id, (m.kind, m.body.pos, m.hp))).collect(),
        drops: g.drops.iter().map(|d| (d.id, d.n, d.body.pos)).collect(),
        casts: e
            .casts
            .iter()
            .map(|c| (c.who, c.rod, c.line.is_some(), c.line.is_some_and(|l| l.fight.is_some())))
            .collect(),
        trees: e.trees.len(),
        me: (
            g.player.body.pos,
            g.player.hp,
            g.player.dead,
            net::frame(&(&g.player.bag, g.player.garb, g.player.charms)),
            g.player.body.wet,
        ),
        parts,
        words: words(g),
    }
}
fn words(g: &Game) -> BTreeMap<String, String> {
    let mut w = BTreeMap::new();
    let mut put = |k: String, v: String| {
        w.insert(k, v);
    };
    for k in &g.kin {
        put(format!("panel: doing {}", k.id), format!("{:?}", g.doing(k)));
        put(format!("panel: tired {}", k.id), format!("{:?}", g.tired(k)));
        put(format!("panel: held up {}", k.id), k.gear.stuck.clone());
        put(format!("panel: why {}", k.id), k.gear.why.clone());
    }
    put("panel: lacking".into(), format!("{:?}", g.lacking()));
    put("panel: raids to come".into(), format!("{:?}", g.forecast().map(|f| (f.0, (f.1 * 10.0) as i32))));
    put(
        "panel: goals".into(),
        g.current_goals()
            .iter()
            .map(|q| format!("{} {:?}", q.id, g.goal_count(&q.test)))
            .collect::<Vec<_>>()
            .join("; "),
    );
    put("panel: free bed".into(), format!("{:?}", g.free_bed().is_some()));
    put("panel: beds".into(), format!("{:?}", g.beds()));
    put("panel: days of food".into(), format!("{:.0}", g.food_days()));
    put("panel: kin at most".into(), format!("{}", g.kin_cap()));
    put("panel: places to travel to".into(), format!("{:?}", g.destinations()));
    put("panel: next level".into(), format!("{}", g.next_level_at()));
    put(
        "panel: blocks to go".into(),
        if g.ext.mind.site.is_some() { format!("{}", g.ext.mind.site_left) } else { String::new() },
    );
    put("panel: ask".into(), format!("{:?}", g.asking_me().map(|a| (a.by, a.line.clone()))));
    w
}

#[derive(Default)]
pub struct Notes {
    pub seen: BTreeMap<String, (u32, String)>,
    pub looks: u32,
}
impl Notes {
    fn add(&mut self, kind: &str, what: String) {
        let e = self.seen.entry(kind.into()).or_insert((0, what));
        e.0 += 1;
    }
    fn print(&self, title: &str) {
        println!("   {title}: {} looks, {} kinds of difference", self.looks, self.seen.len());
        for (k, (n, w)) in &self.seen {
            println!("      {k}: {n} times, first: {}", w.chars().take(260).collect::<String>());
        }
    }
}

/// Holds player `i`'s screen against the server. Right after the slow part has gone out, with no delay on the line.
fn look(lab: &mut Lab, i: usize, notes: &mut Notes, slow: bool) {
    notes.looks += 1;
    let s = lab.view(i, |g| facts(g));
    let c = facts(&lab.players[i].game);
    let at = s.me.0;
    let who = format!("{} at {:?}, day {} {:.3}", lab.players[i].name, at.floor(), s.day, s.time);
    let near = |p: Vec2| (p - at).abs().x < SIGHT.x && (p - at).abs().y < SIGHT.y;
    if at.distance(c.me.0) > 0.6 {
        notes.add("own place", format!("{who}: server {at:?}, here {:?}", c.me.0));
    }
    if (s.me.1 - c.me.1).abs() > 8.0 || (s.me.2 > 0.0) != (c.me.2 > 0.0) {
        notes.add("own health", format!("{who}: {} / {} and {} / {}", s.me.1, s.me.2, c.me.1, c.me.2));
    }
    if s.me.3 != c.me.3 {
        notes.add("own pack", who.clone());
    }
    for (id, k) in &s.kin {
        let Some(m) = c.kin.get(id) else {
            if slow {
                notes.add(
                    if near(k.1) { "person missing in sight" } else { "person missing far off" },
                    format!("{who}: {} {id} at {:?}", k.0, k.1),
                );
            }
            continue;
        };
        if near(k.1) {
            let lag = if k.1.distance(at) < 20.0 { 0.35 } else { 1.8 };
            if k.1.distance(m.1) > lag {
                notes.add(
                    "person elsewhere",
                    format!("{who}: {} server {:?} here {:?}, {}", k.0, k.1, m.1, k.2),
                );
            }
            if (k.3, k.4) != (m.3, m.4) && k.1.distance(at) < 19.0 {
                notes.add(
                    "person asleep or down",
                    format!("{who}: {} {:?} here {:?}", k.0, (k.3, k.4), (m.3, m.4)),
                );
            }
            if k.2 != m.2 && k.1.distance(at) < 19.0 {
                notes.add("person's task", format!("{who}: {} {} here {}", k.0, k.2, m.2));
            }
        }
        if slow && k.6 != m.6 {
            notes.add("person's gear", format!("{who}: {}", k.0));
        }
    }
    if slow {
        for (id, k) in &c.kin {
            if !s.kin.contains_key(id) {
                notes.add("person who is not there", format!("{who}: {} {id}", k.0));
            }
        }
    }
    for (id, m) in &s.mobs {
        if near(m.1) {
            match c.mobs.get(id) {
                None => notes.add(
                    "creature missing",
                    format!("{who}: {} at {:?}", cavaria::sim::db::db().creatures[m.0 as usize].name, m.1),
                ),
                Some(o) if o.0 != m.0 => {
                    notes.add("creature of another kind", format!("{who}: {} {}", m.0, o.0));
                }
                Some(o) if o.1.distance(m.1) > if m.1.distance(at) < 19.0 { 0.5 } else { 3.0 } => {
                    notes.add(
                        "creature elsewhere",
                        format!(
                            "{who}: {} server {:?} here {:?}",
                            cavaria::sim::db::db().creatures[m.0 as usize].name,
                            m.1,
                            o.1
                        ),
                    );
                }
                _ => {}
            }
        }
    }
    for (id, m) in &c.mobs {
        if !s.mobs.contains_key(id) {
            notes.add("creature that is not there", format!("{who}: kind {} at {:?}", m.0, m.1));
        }
    }
    let count = |f: &Facts| {
        f.drops
            .iter()
            .filter(|d| (d.2 - at).abs().x < SIGHT.x - 2.0 && (d.2 - at).abs().y < SIGHT.y - 2.0)
            .map(|d| d.1)
            .sum::<u32>()
    };
    if count(&s) != count(&c) {
        notes.add("things on the ground", format!("{who}: {} here {}", count(&s), count(&c)));
    }
    if s.trees != c.trees {
        notes.add("falling trees", format!("{who}: {} here {}", s.trees, c.trees));
    }
    let casts = |f: &Facts| {
        f.casts.iter().filter(|k| s.kin.get(&k.0).is_some_and(|p| near(p.1))).copied().collect::<Vec<_>>()
    };
    if casts(&s) != casts(&c) {
        notes.add("rods of others", format!("{who}: {:?} here {:?}", casts(&s), casts(&c)));
    }
    if slow {
        if s.day != c.day || (s.time - c.time).abs() > 0.004 {
            notes.add("clock", format!("{who}: {} {:.4} here {} {:.4}", s.day, s.time, c.day, c.time));
        }
        if s.season != c.season {
            notes.add("season", format!("{who}: {} here {}", s.season, c.season));
        }
        if s.air.iter().zip(&c.air).any(|(a, b)| (a - b).abs() > 0.02) {
            notes.add("warmth of the air", format!("{who}: {:?} here {:?}", s.air, c.air));
        }
        if (s.light - c.light).abs() > 0.03 {
            notes.add("daylight", format!("{who}: {} here {}", s.light, c.light));
        }
        for (k, v) in &s.parts {
            if c.parts.get(k) != Some(v) {
                notes
                    .add(&format!("part {k}"), format!("{who}: {} bytes here {}", v.len(), c.parts[k].len()));
            }
        }
    }
    if slow {
        for (k, v) in &s.words {
            if c.words.get(k) != Some(v) {
                let short = k.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ').to_string();
                notes.add(&short, format!("{who}: {k}: {v} here {:?}", c.words.get(k)));
            }
        }
    }
}
/// All ground the server takes this player to have.
fn ground(lab: &Lab, i: usize, notes: &mut Notes) {
    let (s, c) = lab.pair(i);
    let who = &lab.players[i].name;
    for k in lab.regions(i) {
        let (x0, y0) = (k.0 * R, k.1 * H);
        if !s.world.is_hot(k) {
            continue;
        }
        if !c.world.is_hot(k) {
            notes.add(
                "ground the server takes for sent is not in memory here",
                format!("{who}: region {k:?}, they are at {:?}", c.player.body.tile()),
            );
            continue;
        }
        let (mut n, mut first) = (0, None);
        for y in y0..y0 + H {
            for x in x0..x0 + R {
                let a = (s.world.get(x, y), s.world.wall(x, y), s.world.meta(x, y), s.world.liquid(x, y));
                let b = (c.world.get(x, y), c.world.wall(x, y), c.world.meta(x, y), c.world.liquid(x, y));
                if a != b {
                    n += 1;
                    first.get_or_insert((x, y, a, b));
                }
            }
        }
        if let Some((x, y, a, b)) = first {
            notes.add(
                "ground",
                format!(
                    "{who} (tick {}): region {k:?} {n} tiles, first ({x},{y}) server {} {a:?} here {} {b:?}",
                    s.tick,
                    tile_def(a.0).name,
                    tile_def(b.0).name
                ),
            );
        }
    }
}

fn rates(lab: &Lab, i: usize, title: &str, from: usize) {
    let p = &lab.players[i];
    let mut v: Vec<u32> = p.seconds.iter().skip(from).copied().collect();
    if v.is_empty() {
        return;
    }
    let mean = v.iter().map(|n| f64::from(*n)).sum::<f64>() / v.len() as f64 / 1000.0;
    v.sort_unstable();
    let at = |q: f64| f64::from(v[((v.len() - 1) as f64 * q) as usize]) / 1000.0;
    println!(
        "   {title}: {} s, mean {mean:.2} KB/s, half under {:.2}, 95 in 100 under {:.2}, most {:.1}; join {} KB on the wire ({} KB open)",
        v.len(),
        at(0.5),
        at(0.95),
        at(1.0),
        p.welcome / 1000,
        p.welcome_raw / 1000
    );
    let secs = p.seconds.len().max(1) as f64;
    let mut k: Vec<_> = p
        .kinds
        .iter()
        .filter(|k| k.0 != "Welcome")
        .map(|(k, (n, b))| (k.trim_end().to_string(), *n, *b as f64 / secs / 1000.0))
        .collect();
    k.sort_by(|a, b| b.2.total_cmp(&a.2));
    let l: Vec<String> = k
        .iter()
        .filter(|k| k.2 > 0.02)
        .map(|k| format!("{}{} {:.2}", if k.0.starts_with(' ') { "·" } else { "" }, k.0.trim(), k.2))
        .collect();
    println!("      KB/s by message (· parts of a Tick before packing): {}", l.join(", "));
}

/// Somebody with something to do.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Job {
    Stand,
    Roam,
    Fell,
    Fish,
    Skate,
}
struct Hand {
    job: Job,
    bot: Bot,
}
fn play(lab: &mut Lab, i: usize, h: &mut Hand) -> (Input, usize) {
    let t = lab.now;
    let g = &lab.players[i].game;
    if !lab.players[i].joined {
        return (Input::default(), 0);
    }
    let c = g.player.body.center();
    match h.job {
        Job::Stand => (Input { aim: c, ..Input::default() }, 0),
        Job::Roam => (h.bot.input(g), 0),
        Job::Skate => (
            Input {
                x: if (t / 150).is_multiple_of(2) { 1.0 } else { -1.0 },
                jump_hit: t.is_multiple_of(97),
                jump: t % 97 < 10,
                aim: c,
                ..Input::default()
            },
            0,
        ),
        Job::Fell => {
            // To the nearest trunk that stands on ground, and at it.
            let near = |r: i32| {
                let (px, py) = g.player.body.tile();
                (-r..=r)
                    .flat_map(move |dx| (-12..=4).map(move |dy| (px + dx, py + dy)))
                    .filter(|p| {
                        g.world.get(p.0, p.1) == tile::TRUNK
                            && g.world.solid(p.0, p.1 + 1)
                            && g.world.get(p.0, p.1 + 1) != tile::TRUNK
                    })
                    .min_by_key(|p| (p.0 - px).abs() + (p.1 - py).abs())
            };
            match near(40) {
                Some(p) => {
                    let to = vec2(p.0 as f32 + 0.5, p.1 as f32 + 0.5);
                    let d = to.x - c.x;
                    let x = if d.abs() > 1.6 { d.signum() } else { 0.0 };
                    (
                        Input {
                            x,
                            jump_hit: t.is_multiple_of(40),
                            jump: t % 40 < 14,
                            main: d.abs() < 3.0,
                            main_hit: t.is_multiple_of(30),
                            aim: to,
                            ..Input::default()
                        },
                        0,
                    )
                }
                None => (h.bot.input(g), 0),
            }
        }
        Job::Fish => {
            let l = g.ext.nature.line;
            let f = l.and_then(|l| l.fight);
            let side = if g.world.liquid((c.x + 4.0) as i32, c.y as i32 + 2).0 > 0 { 1.0 } else { -1.0 };
            let mut inp = Input { aim: c + vec2(6.0 * side, 1.5), ..Input::default() };
            match (l, f) {
                (None, _) => inp.main_hit = t.is_multiple_of(90),
                (Some(l), None) => {
                    inp.main_hit = g.ext.nature.floating && l.wait < 0.0 && t.is_multiple_of(10)
                        || l.wait > 90.0 && t.is_multiple_of(600);
                }
                (_, Some(f)) => {
                    inp.main = f.ten < 0.75 && f.mood != Mood::Jump;
                    inp.x = if f.mood == Mood::Run { -f32::from(f.side) } else { 0.0 };
                }
            }
            (inp, 0)
        }
    }
}
fn give(lab: &mut Lab, i: usize, slot: usize, id: u16, n: u32) {
    lab.person(i).bag.0[slot] = Some(Stack { id, n });
}

/// Runs for a while, looks at every screen now and then, and counts who was told of what.
struct Told {
    made: BTreeMap<String, u32>,
    got: BTreeMap<String, u32>,
}
fn name(f: &Fx) -> Option<&'static str> {
    Some(match f {
        Fx::Scene { .. } => "Scene",
        Fx::Cut(_) => "Cut",
        Fx::Act { .. } => "Act",
        Fx::Passing { .. } => "Passing",
        Fx::Toast { .. } => "Toast",
        Fx::Arrive { .. } => "Arrive",
        Fx::Say { .. } => "Say",
        _ => return None,
    })
}
fn run_on(lab: &mut Lab, hands: &mut [Hand], secs: f32, every: u64, notes: &mut Notes, told: &mut [Told]) {
    for _ in 0..(secs * 60.0) as u64 {
        let inputs: Vec<(Input, usize)> =
            (0..lab.players.len()).map(|i| play(lab, i, &mut hands[i])).collect();
        lab.tick(&inputs);
        let made = std::mem::take(&mut lab.made);
        for i in 0..lab.players.len() {
            let got = std::mem::take(&mut lab.players[i].fx);
            if i >= told.len() || !lab.here(i) {
                continue;
            }
            let at = lab.person(i).body.center();
            for f in &made {
                if let Some(n) = name(f).filter(|_| fx_at(f).is_none_or(|p| p.distance(at) < HEARING - 1.0)) {
                    *told[i].made.entry(n.into()).or_default() += 1;
                }
            }
            for f in got.iter().filter_map(name) {
                *told[i].got.entry(f.into()).or_default() += 1;
            }
        }
        let tick = lab.seen().tick;
        if every > 0 && tick.is_multiple_of(every) && tick.is_multiple_of(SNAP_EVERY) {
            for i in 0..lab.players.len() {
                if lab.here(i) && lab.players[i].joined && lab.players[i].lag == 0 {
                    // Newcomers wait for their first slow part.
                    if lab.now > lab.players[i].joined_at + 2 * FULL_EVERY {
                        look(lab, i, notes, tick.is_multiple_of(FULL_EVERY));
                        if tick.is_multiple_of(every * 5) {
                            ground(lab, i, notes);
                        }
                    }
                }
            }
        }
    }
}
fn tolds(n: usize) -> Vec<Told> {
    (0..n).map(|_| Told { made: BTreeMap::new(), got: BTreeMap::new() }).collect()
}
fn lab(g: Game, what: &str) -> Lab {
    let d = std::env::temp_dir().join(format!("cavaria-lab-{}-{what}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    Lab::new(g, &d)
}
fn hands(jobs: &[Job]) -> Vec<Hand> {
    jobs.iter().enumerate().map(|(i, j)| Hand { job: *j, bot: Bot::new(100 + i as u64) }).collect()
}
fn put(lab: &mut Lab, i: usize, x: i32, y: Option<i32>) {
    // The way a player would come there, but at once: the ground first.
    lab.person(i).teleport(vec2(x as f32 + 0.5, y.unwrap_or(60) as f32));
    lab.world().keep_world();
    let y = y.unwrap_or_else(|| lab.seen().world.surface_at(x));
    lab.person(i).teleport(vec2(x as f32 + 0.5, y as f32 - 0.5));
}
fn printed(told: &[Told]) {
    let mut a: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for t in told {
        for (k, n) in &t.made {
            a.entry(k.clone()).or_default().0 += n;
        }
        for (k, n) in &t.got {
            a.entry(k.clone()).or_default().1 += n;
        }
    }
    println!("   told near them (made, arrived): {a:?}");
}

#[test]
#[ignore = "prints what differs, for a person to read"]
fn two_by_a_lake_through_a_winter() {
    // Two at a pond from late autumn into deep winter and out into spring, a day in a minute at times.
    println!("== two guests, a lake and a winter");
    let mut g = colony(7, 7);
    g.next_tide = 9999;
    let h = g.world.hearth.0;
    let k = g.world.waters_near(h - 160, h + 160).into_iter().find(|k| k.kind == Kind::Pond).expect("a pond");
    g.set_date(17.3);
    let mut l = lab(g, "two");
    l.join("Ada", 0, 0, 0.0).unwrap();
    l.join("Bo", 0, 0, 0.0).unwrap();
    let mut hs = hands(&[Job::Fish, Job::Skate]);
    let (mut notes, mut told) = (Notes::default(), tolds(2));
    give(&mut l, 0, 0, item::ROD_SILVER, 1);
    put(&mut l, 0, k.x - k.half - 2, Some(k.level - 1));
    put(&mut l, 1, k.x + k.half + 3, Some(k.level - 1));
    let mut fell = 0;
    for step in 0..60 {
        run_on(&mut l, &mut hs, 20.0, 120, &mut notes, &mut told);
        let t = l.seen().time + 0.12;
        let w = l.world();
        (w.day, w.time) = (w.day + t as u32, t.fract());
        fell += u32::from(l.person(1).body.wet);
        if step % 6 == 5 {
            // Bo goes out on the ice in the middle.
            put(&mut l, 1, k.x, Some(k.level));
        }
        if step == 30 {
            // Ada is cut off and comes back with the token.
            let token = l.players[0].token;
            l.cut(0);
            run_on(&mut l, &mut hs, 5.0, 0, &mut notes, &mut told);
            l.join("Ada", token, 0, 0.0).unwrap();
        }
    }
    println!(
        "   ended on {} ({}), Bo was in the water at {fell} of 60 looks, holes {}",
        l.seen().world.now.title(),
        l.seen().day,
        l.seen().ext.year.holes.len()
    );
    notes.print("differences");
    printed(&told);
    rates(&l, 0, "Ada, fishing", 5);
    rates(&l, 1, "Bo, on the ice", 5);
}

#[test]
#[ignore = "prints what differs, for a person to read"]
fn eight_far_apart_in_four_seasons() {
    println!("== eight, who come one after the other, go far apart, and leave");
    let mut g = colony(11, 14);
    g.day = 6;
    let mut l = lab(g, "eight");
    let mut hs =
        hands(&[Job::Roam, Job::Fell, Job::Fish, Job::Roam, Job::Roam, Job::Roam, Job::Skate, Job::Roam]);
    let (mut notes, mut told) = (Notes::default(), tolds(8));
    let h = l.seen().world.hearth;
    for (i, n) in NAMES.iter().enumerate() {
        l.join(n, 0, 0, 0.0).unwrap();
        run_on(&mut l, &mut hs, 12.0, 120, &mut notes, &mut told);
        assert_eq!(l.players.len(), i + 1);
    }
    println!(
        "   all in after {} s: {} people about, host is {}",
        l.now / 60,
        l.seen().kin.len(),
        (0..8).find(|i| l.is_host(*i)).unwrap()
    );
    notes.print("while they came");
    let mut notes = Notes::default();
    give(&mut l, 1, 0, item::AXE_COPPER, 1);
    give(&mut l, 2, 0, item::ROD_SILVER, 1);
    for i in [0, 3, 4, 5, 7] {
        give(&mut l, i, 0, item::PICK_SILVER, 1);
    }
    // To other lands, and deep down.
    put(&mut l, 3, h.0 + 5_000, None);
    put(&mut l, 4, h.0 - 9_000, None);
    put(&mut l, 5, h.0 + 700, Some(2_400));
    let far = l.seen().world.waters_near(h.0 + 20_000, h.0 + 24_000).into_iter().next();
    if let Some(k) = far {
        put(&mut l, 2, k.x - k.half - 2, Some(k.level - 1));
        put(&mut l, 6, k.x + k.half + 2, Some(k.level - 1));
    }
    let lands: Vec<String> = (0..8)
        .map(|i| {
            let x = l.person(i).body.tile().0;
            cavaria::sim::clime::land_name(l.seen().world.climate_at(x)).to_string()
        })
        .collect();
    println!("   lands: {lands:?}, water far off: {}", far.is_some());
    run_on(&mut l, &mut hs, 90.0, 120, &mut notes, &mut told);
    for (step, day) in [(0, 14.2), (1, 19.8), (2, 21.3), (3, 1.4)] {
        l.world().set_date(day);
        l.world().ext.nature.weather.rain = 1.0;
        run_on(&mut l, &mut hs, 45.0, 120, &mut notes, &mut told);
        match step {
            0 => {
                // Hal leaves for good and somebody new takes a place; the host is cut off and their seat runs out.
                l.leave(7);
                let host = (0..8).find(|i| l.is_host(*i)).unwrap();
                l.cut(host);
                run_on(&mut l, &mut hs, 5.0, 120, &mut notes, &mut told);
                l.forget(host);
                run_on(&mut l, &mut hs, 5.0, 120, &mut notes, &mut told);
                let now = (0..8).find(|i| l.is_host(*i));
                println!("   the host was {host}, now {now:?}");
            }
            1 => {
                // Everybody comes home.
                for (i, dx) in (0..l.players.len()).zip(0..) {
                    if l.here(i) {
                        put(&mut l, i, h.0 + 3 + dx, None);
                    }
                }
            }
            2 => {
                // And away again.
                for (i, dx) in (0..l.players.len()).zip(0..) {
                    if l.here(i) {
                        put(&mut l, i, h.0 - 2_000 + 700 * dx, None);
                    }
                }
            }
            _ => {}
        }
        println!(
            "   {}: {} KB saved, {} people",
            l.seen().world.now.title(),
            l.save_bytes().len() / 1000,
            l.seen().kin.len()
        );
    }
    notes.print("differences far apart, in four seasons");
    printed(&told);
    for i in 0..8 {
        rates(&l, i, &format!("{} ({:?})", NAMES[i], hs[i].job), 10);
    }
    // What the server keeps: everybody goes home into the colony.
    let kin = l.seen().kin.len();
    let g = save::decode(&l.save_bytes()).expect("the server's save opens");
    println!(
        "   the save of a server with guests in it: {kin} people and {} guests become {}",
        l.seen().ext.guests.len(),
        g.kin.len()
    );
}

#[test]
#[ignore = "prints what differs, for a person to read"]
fn slow_lines() {
    println!("== slow lines");
    for (title, lag, kbs) in [
        ("near", 0, 0.0),
        ("a quarter second away", 8, 0.0),
        ("64 KB/s, 0.3 s away", 9, 64.0),
        ("16 KB/s, 0.5 s away", 15, 16.0),
        ("4 KB/s, 0.5 s away", 15, 4.0),
        ("2 KB/s", 15, 2.0),
    ] {
        let mut g = colony(11, 14);
        g.day = 6;
        let mut l = lab(g, "slow");
        l.join("Near", 0, 0, 0.0).unwrap();
        let i = l.join("Far", 0, lag, kbs * 1000.0 / 60.0).unwrap();
        let mut hs = hands(&[Job::Roam, Job::Roam]);
        let (mut notes, mut told) = (Notes::default(), tolds(0));
        let mut waited = 0;
        while !l.players[i].joined && waited < 400 {
            run_on(&mut l, &mut hs, 1.0, 0, &mut notes, &mut told);
            waited += 1;
        }
        let was = (l.players[i].remote.corrections, l.skipped());
        let mut most = 0;
        let mut late = 0;
        for _ in 0..90 {
            run_on(&mut l, &mut hs, 1.0, 0, &mut notes, &mut told);
            most = most.max(l.waiting(i));
            late = late.max(l.seen().tick.saturating_sub(l.players[i].game.tick));
        }
        let c = l.players[i].remote.corrections - was.0;
        println!(
            "   {title}: in the world after {waited} s, joined {}, at most {} KB behind and {:.1} s late, {c} corrections in 90 s, {} updates left out, gone: {:?}",
            l.players[i].joined,
            most / 1000,
            late as f32 / 60.0,
            l.skipped() - was.1,
            l.players[i].gone
        );
        // The line gets good again: after five seconds everything has to be right.
        l.players[i].width = 0.0;
        hs[i].job = Job::Stand;
        run_on(&mut l, &mut hs, 6.0, 0, &mut notes, &mut told);
        l.players[i].lag = 0;
        while !l.seen().tick.is_multiple_of(FULL_EVERY) {
            run_on(&mut l, &mut hs, 1.0 / 59.0, 0, &mut notes, &mut told);
        }
        look(&mut l, i, &mut notes, true);
        ground(&l, i, &mut notes);
        notes.print("after the line got good again");
        rates(&l, i, title, 3);
    }
}

/// A newcomer while something is going on: what is on their screen a few seconds later?
#[test]
#[ignore = "prints what differs, for a person to read"]
fn late_into_something() {
    println!("== late into something");
    for what in [
        "scene",
        "farewell",
        "raid",
        "blizzard",
        "fight with a fish",
        "falling tree",
        "tide",
        "illness",
        "ask",
        "northern lights",
        "frozen lake",
    ] {
        let mut g = colony(7, 9);
        g.day = 5;
        g.next_tide = 9999;
        let h = g.world.hearth.0;
        let k =
            g.world.waters_near(h - 160, h + 160).into_iter().find(|k| k.kind == Kind::Pond).expect("a pond");
        let mut l = lab(g, "late");
        l.join("Ada", 0, 0, 0.0).unwrap();
        let mut hs = hands(&[Job::Stand, Job::Stand]);
        let (mut notes, mut told) = (Notes::default(), tolds(0));
        run_on(&mut l, &mut hs, 10.0, 0, &mut notes, &mut told);
        let at = l.person(0).body.pos;
        match what {
            "scene" => assert!(l.world().stage_now("high_five_miss", at, 1, 0)),
            "farewell" => {
                let n = l.seen().kin.len() - 1;
                l.world().kin[n].body.pos = at;
                l.world().lay_to_rest(n);
            }
            "raid" => l.world().begin_raid(),
            "blizzard" => {
                l.world().set_date(21.4);
                l.world().ext.nature.weather.rain = 1.0;
                l.world().ext.nature.weather.storm = true;
            }
            "northern lights" => l.world().set_date(21.85),
            "frozen lake" => l.world().set_date(21.4),
            "fight with a fish" => {
                give(&mut l, 0, 0, item::ROD_SILVER, 1);
                put(&mut l, 0, k.x - k.half - 2, Some(k.level - 1));
                run_on(&mut l, &mut hs, 1.0, 0, &mut notes, &mut told);
                let hook = vec2(k.x as f32 + 0.5, k.level as f32 + 0.4);
                let fight = Some(Fight::new(0, data().fish[0].big * 1.4, 6.0, hook, 77));
                let g = l.world();
                g.ext.nature.line = Some(Line { bobber: hook, fight, ..Line::default() });
                g.ext.nature.floating = true;
                hs[0].job = Job::Fish;
            }
            "falling tree" => {
                let t = l
                    .seen()
                    .world
                    .find_all(tile::TRUNK)
                    .into_iter()
                    .min_by_key(|t| (t.0 - at.x as i32).abs())
                    .expect("a tree");
                let mut y = t.1;
                while l.seen().world.get(t.0, y + 1) == tile::TRUNK {
                    y += 1;
                }
                l.world().break_tile(t.0, y, 0, true);
            }
            "tide" => {
                l.world().next_tide = 1;
                let mut n = 0;
                while l.seen().tide.is_none() && n < 700 {
                    run_on(&mut l, &mut hs, 1.0, 0, &mut notes, &mut told);
                    n += 1;
                }
            }
            "illness" => {
                for a in 0..5 {
                    l.world().sicken(a, a);
                }
            }
            "ask" => {
                let g = l.world();
                g.kin[3].body.pos = at + vec2(1.0, 0.0);
                g.ask_now(3, cavaria::sim::asks::Want::Food);
            }
            _ => {}
        }
        run_on(&mut l, &mut hs, 0.7, 0, &mut notes, &mut told);
        let i = l.join("Late", 0, 0, 0.0).unwrap();
        run_on(&mut l, &mut hs, 0.2, 0, &mut notes, &mut told);
        while !l.seen().tick.is_multiple_of(SNAP_EVERY) {
            run_on(&mut l, &mut hs, 1.0 / 59.0, 0, &mut notes, &mut told);
        }
        let mut first = Notes::default();
        look(&mut l, i, &mut first, true);
        ground(&l, i, &mut first);
        first.print(&format!("{what}: a fifth of a second after joining"));
        while !l.seen().tick.is_multiple_of(FULL_EVERY) || l.now < l.players[i].joined_at + FULL_EVERY {
            run_on(&mut l, &mut hs, 1.0 / 59.0, 0, &mut notes, &mut told);
        }
        let mut then = Notes::default();
        look(&mut l, i, &mut then, true);
        ground(&l, i, &mut then);
        then.print(&format!("{what}: after two seconds"));
    }
}

/// What a guest costs, in worlds of every size. `LAB_WORLDS` names saves, with commas between them.
#[test]
#[ignore = "prints what differs, for a person to read"]
fn bytes_a_second_in_worlds_of_every_size() {
    let files = std::env::var("LAB_WORLDS").unwrap_or_default();
    let mut worlds: Vec<(String, Vec<u8>)> = files
        .split(',')
        .filter(|f| !f.is_empty())
        .map(|f| (f.rsplit('/').next().unwrap_or(f).into(), std::fs::read(f).expect("the world")))
        .collect();
    if worlds.is_empty() {
        worlds = [2, 14, 30].iter().map(|n| (format!("{n} people"), save::encode(&colony(11, *n)))).collect();
    }
    for (name, b) in &worlds {
        let stand = || vec![Job::Stand, Job::Stand];
        for (title, day, jobs) in [
            ("as saved", None, stand()),
            ("winter, snowing", Some(20.4), stand()),
            ("eight at home", None, vec![Job::Roam; 8]),
        ] {
            let mut g = save::decode(b).expect("it opens");
            if let Some(d) = day {
                g.set_date(d);
                g.ext.nature.weather.rain = 1.0;
            }
            let n = g.kin.len();
            let mut l = lab(g, "cost");
            let mut hs = hands(&jobs);
            let mut notes = Notes::default();
            for name in NAMES.iter().take(jobs.len()) {
                l.join(name, 0, 0, 0.0).unwrap();
            }
            let mut told = tolds(jobs.len());
            run_on(&mut l, &mut hs, 120.0, 600, &mut notes, &mut told);
            let t = std::time::Instant::now();
            let kb = l.save_bytes().len() / 1000;
            println!(
                "  {name}, {n} people, {title}: {kb} KB as a save, written in {} ms",
                t.elapsed().as_millis()
            );
            rates(&l, 1, "a guest", 5);
            notes.print("differences");
        }
    }
}

/// To and fro over the line where ground is folded away, with a delay on the line, while somebody else changes it.
#[test]
#[ignore = "prints what differs, for a person to read"]
fn to_and_fro_over_the_edge_of_the_ground() {
    println!("== walking to and fro between regions while others dig there");
    let mut g = colony(11, 6);
    g.day = 3;
    g.next_tide = 9999;
    let mut l = lab(g, "border");
    let h = l.seen().world.hearth;
    l.join("Digger", 0, 0, 0.0).unwrap();
    l.join("Walker", 0, 6, 0.0).unwrap();
    let mut hs = hands(&[Job::Roam, Job::Stand]);
    give(&mut l, 0, 0, item::PICK_SILVER, 1);
    let (mut notes, mut told) = (Notes::default(), tolds(0));
    run_on(&mut l, &mut hs, 3.0, 0, &mut notes, &mut told);
    let mut d = Dice(5);
    for n in 0..80 {
        let far = [350, 450, 590, 650, 790, 830, 1_000, 1_250][d.below(8) as usize];
        put(&mut l, 1, h.0 + if n % 2 == 0 { far } else { d.below(300).cast_signed() }, None);
        run_on(&mut l, &mut hs, 0.3 + d.f() * 3.0, 0, &mut notes, &mut told);
        if n % 4 == 3 {
            l.players[1].lag = 0;
            hs[0].job = Job::Stand;
            run_on(&mut l, &mut hs, 1.0, 0, &mut notes, &mut told);
            while !l.seen().tick.is_multiple_of(SNAP_EVERY) {
                run_on(&mut l, &mut hs, 1.0 / 59.0, 0, &mut notes, &mut told);
            }
            notes.looks += 1;
            ground(&l, 1, &mut notes);
            l.players[1].lag = 6;
            hs[0].job = Job::Roam;
        }
    }
    notes.print("differences");
    rates(&l, 1, "the one who walks", 3);
}

/// Commands a guest sends past their own game.
#[test]
#[ignore = "prints what differs, for a person to read"]
fn commands_no_game_would_send() {
    use cavaria::sim::mind::Habit;
    println!("== commands no game would send");
    let g = colony(7, 9);
    let mut l = lab(g, "rude");
    l.join("Host", 0, 0, 0.0).unwrap();
    let i = l.join("Rude", 0, 0, 0.0).unwrap();
    let mut hs = hands(&[Job::Stand, Job::Stand]);
    let (mut notes, mut told) = (Notes::default(), tolds(0));
    run_on(&mut l, &mut hs, 3.0, 0, &mut notes, &mut told);
    let before = (l.seen().ext.mind.no_build, l.seen().ext.mind.no_trek, l.seen().ext.renown.perks.len());
    for on in [true, false] {
        for h in [Habit::Build, Habit::Trek] {
            l.players[i].remote.command(Cmd::Habit(h, on));
            run_on(&mut l, &mut hs, 0.5, 0, &mut notes, &mut told);
            println!(
                "   a guest sends {h:?} {on}: no_build {} no_trek {}",
                l.seen().ext.mind.no_build,
                l.seen().ext.mind.no_trek
            );
        }
    }
    l.players[i].remote.command(Cmd::Answer(true));
    l.players[i].remote.command(Cmd::Perk(0));
    run_on(&mut l, &mut hs, 0.5, 0, &mut notes, &mut told);
    println!("   before {before:?}");
}

/// Blocks put where somebody stands: by another player, and by Kin.
#[test]
#[ignore = "prints what differs, for a person to read"]
fn a_block_where_somebody_stands() {
    println!("== a block where somebody stands");
    let mut g = colony(7, 9);
    g.next_tide = 9999;
    let mut l = lab(g, "walled");
    l.join("Host", 0, 0, 0.0).unwrap();
    l.join("Bo", 0, 0, 0.0).unwrap();
    let mut hs = hands(&[Job::Stand, Job::Stand]);
    let (mut notes, mut told) = (Notes::default(), tolds(0));
    run_on(&mut l, &mut hs, 3.0, 0, &mut notes, &mut told);
    let h = l.seen().world.hearth;
    for (who, by) in [(0usize, 1usize), (1, 0)] {
        let name = ["host", "guest"][who];
        put(&mut l, who, h.0 + 22, None);
        put(&mut l, by, h.0 + 25, None);
        run_on(&mut l, &mut hs, 2.0, 0, &mut notes, &mut told);
        let t = l.person(who).body.tile();
        println!(
            "   the {name} at {t:?}: tile_taken {}, can_place {}",
            l.seen().tile_taken(t),
            l.seen().can_place(item::PLANKS, t.0, t.1, false)
        );
        give(&mut l, by, 0, item::PLANKS, 20);
        let aim = vec2(t.0 as f32 + 0.5, t.1 as f32 + 0.5);
        for n in 0..60 {
            let mut inputs = [(Input::default(), 0usize), (Input::default(), 0usize)];
            inputs[by].0 = Input { aim, main: true, main_hit: n % 20 == 0, ..Input::default() };
            l.tick(&inputs);
        }
        let there = l.seen().world.get(t.0, t.1);
        let from = l.person(who).body.pos;
        for n in 0..180 {
            let mut inputs = [(Input::default(), 0usize), (Input::default(), 0usize)];
            inputs[who].0 = Input {
                x: if n < 90 { 1.0 } else { -1.0 },
                jump: n % 30 < 12,
                jump_hit: n % 30 == 0,
                ..Input::default()
            };
            l.tick(&inputs);
        }
        let to = l.person(who).body.pos;
        println!(
            "   the other player puts planks there: the tile is {} now, and three seconds of walking and jumping take the {name} from {from:?} to {to:?}",
            tile_def(there).name
        );
        l.world().world.set(t.0, t.1, tile::AIR);
        // The same by a Kin with a mark.
        put(&mut l, who, h.0 + 9, None);
        put(&mut l, by, h.0 + 25, None);
        run_on(&mut l, &mut hs, 1.0, 0, &mut notes, &mut told);
        let t = l.person(who).body.tile();
        l.world().marks.insert(t, MarkEntry { mark: Mark::Build(item::PLANKS), by: 0, retry: 0 });
        let mut n = 0;
        while l.seen().world.get(t.0, t.1) != tile::PLANKS && n < 60 {
            run_on(&mut l, &mut hs, 1.0, 0, &mut notes, &mut told);
            n += 1;
        }
        println!(
            "   a Kin is to build planks where the {name} stands, {t:?}: after {n} s the tile is {}",
            tile_def(l.seen().world.get(t.0, t.1)).name
        );
        l.world().marks.remove(&t);
        l.world().world.set(t.0, t.1, tile::AIR);
    }
}

/// Everybody leaves in the same moment: the save stays about the host, and nobody is mixed up.
#[test]
fn all_leaving_at_once_mixes_nobody_up() {
    let mut l = lab(colony(7, 7), "leaving");
    for name in ["Ada", "Bo", "Cy"] {
        l.join(name, 0, 0, 0.0).expect("a seat");
    }
    let me = |l: &Lab| l.seen().ext.me.as_ref().map(|m| m.id);
    let host = me(&l);
    let guests: Vec<u32> = l.seen().ext.guests.iter().filter_map(|g| Some(g.me.as_ref()?.id)).collect();
    assert_eq!(guests.len(), 2);
    l.all_leave();
    assert_eq!(me(&l), host, "the first Lantern went to somebody who left");
    assert!(guests.iter().all(|id| l.seen().kin.iter().any(|k| k.id == *id)), "all are back in the colony");
}

/// The host leaves while one guest has lost their link: the one who still plays is the next host.
#[test]
fn the_next_host_is_somebody_who_is_there() {
    let mut l = lab(colony(7, 7), "next-host");
    let [ada, bo, cy] = ["Ada", "Bo", "Cy"].map(|n| l.join(n, 0, 0, 0.0).expect("a seat"));
    assert!(l.is_host(ada));
    l.cut(bo);
    l.leave(ada);
    assert!(l.is_host(cy));
}
