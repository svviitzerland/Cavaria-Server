//! A real server on 127.0.0.1 with two players joining over TCP from this process.
// Tile coordinates near home and byte counts for a printout: small, exact enough.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
// Tile arithmetic reads best as x, y, t, r, c.
#![allow(clippy::many_single_char_names)]
use cavaria::net::remote::{self, JoinError, Remote};
use cavaria::net::{self, Down, OLDEST, PROTOCOL, Refusal, Up};
use cavaria::sim::body::DT;
use cavaria::sim::db::{tile, tile_def};
use cavaria::sim::game::{Cmd, Fx, Game};
use cavaria::sim::player::{Input, REACH};
use cavaria::sim::save;
use cavaria_server::{Config, Handle, start};
use glam::{Vec2, vec2};
use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Player {
    net: Remote,
    game: Game,
    sel: usize,
}
impl Player {
    fn join(addr: SocketAddr, name: &str) -> Self {
        let s = remote::connect(&addr.to_string(), name).expect("join");
        Player { net: s.remote, game: s.game, sel: 5 }
    }
    fn me(&self) -> u32 {
        self.game.ext.me.as_ref().expect("steering someone").id
    }
    fn pos(&self) -> Vec2 {
        self.game.player.body.pos
    }
    /// Where `other` stands, as this player's copy of the world shows them.
    fn sees(&self, other: u32) -> Option<Vec2> {
        self.game.kin.iter().find(|k| k.id == other).map(|k| k.body.pos)
    }
}

/// Runs both players at the game's tick rate for `ticks`, each with its own controls.
fn play(ps: &mut [&mut Player], ticks: u32, mut input: impl FnMut(usize, &Game) -> Input) {
    let mut next = Instant::now();
    for _ in 0..ticks {
        for (i, p) in ps.iter_mut().enumerate() {
            p.net.poll(&mut p.game);
            p.game.fx.clear();
            let inp = input(i, &p.game);
            p.net.input(&mut p.game, &inp, p.sel);
            assert!(p.net.closed.is_none(), "connection closed: {:?}", p.net.closed);
        }
        next += Duration::from_secs_f32(DT);
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    for p in ps.iter_mut() {
        p.net.poll(&mut p.game);
    }
}

fn server(name: &str) -> (Handle, PathBuf) {
    let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let cfg = Config {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        world: "shared".into(),
        seed: 7,
        data: data.clone(),
        log: false,
        ..Config::default()
    };
    (start(cfg).expect("server starts"), data)
}

/// A tile the player can break with bare hands from where they stand, nearest first.
fn diggable(g: &Game) -> Option<((i32, i32), Vec2)> {
    let c = g.player.body.center();
    let mut best: Option<((i32, i32), Vec2, f32)> = None;
    let r = REACH as i32;
    for y in -r..=r {
        for x in -r..=r {
            let aim = vec2((c.x + x as f32).floor() + 0.5, (c.y + y as f32).floor() + 0.5);
            let Some(t) = g.dig_target(aim) else { continue };
            let id = g.world.get(t.0, t.1);
            let d = tile_def(id);
            let (_, ok) = d.power(None);
            let plain = matches!(id, tile::DIRT | tile::GRASS | tile::SAND | tile::SNOW | tile::CLAY);
            if ok && plain && best.as_ref().is_none_or(|b| d.hard < b.2) {
                best = Some((t, vec2(t.0 as f32 + 0.5, t.1 as f32 + 0.5), d.hard));
            }
        }
    }
    best.map(|b| (b.0, b.1))
}

#[test]
fn two_players_share_one_world() {
    let (srv, data) = server("two");
    let addr = srv.addr;
    let mut a = Player::join(addr, "Ada");
    let mut b = Player::join(addr, "Bo");
    play(&mut [&mut a, &mut b], 30, |_, _| Input::default());
    let (ida, idb) = (a.me(), b.me());
    assert_ne!(ida, idb, "each player steers a Kin of their own");
    assert!(b.game.kin.iter().all(|k| k.id != idb), "nobody sees themselves twice");

    // Ada digs; both copies of the world must agree on the hole.
    let ((x, y), aim) = diggable(&a.game).expect("something to dig near home");
    let was = a.game.world.get(x, y);
    assert_eq!(was, b.game.world.get(x, y));
    let start = Instant::now();
    while a.game.world.get(x, y) == was || b.game.world.get(x, y) == was {
        assert!(start.elapsed() < Duration::from_secs(45), "the tile at {x},{y} never broke");
        play(&mut [&mut a, &mut b], 20, |i, _| {
            if i == 0 {
                Input { main: true, main_hit: true, aim, ..Default::default() }
            } else {
                Input::default()
            }
        });
    }
    play(&mut [&mut a, &mut b], 6, |_, _| Input::default());
    assert_eq!(a.game.world.get(x, y), b.game.world.get(x, y), "both see the same ground");
    assert_ne!(a.game.world.get(x, y), was);

    // Bo walks; Ada sees Bo where Bo is, and Bo sees Ada.
    let from = b.pos();
    for dir in [1.0, -1.0] {
        play(&mut [&mut a, &mut b], 50, |i, _| Input {
            x: if i == 1 { dir } else { 0.0 },
            ..Default::default()
        });
        if (b.pos().x - from.x).abs() > 1.5 {
            break;
        }
    }
    play(&mut [&mut a, &mut b], 12, |_, _| Input::default());
    assert!((b.pos().x - from.x).abs() > 1.5, "Bo moved: {from} to {}", b.pos());
    let seen = a.sees(idb).expect("Ada sees Bo");
    assert!(seen.distance(b.pos()) < 0.5, "Ada sees Bo at {seen}, Bo is at {}", b.pos());
    let seen = b.sees(ida).expect("Bo sees Ada");
    assert!(seen.distance(a.pos()) < 0.5, "Bo sees Ada at {seen}, Ada is at {}", a.pos());

    // Nonsense from a player changes nothing and breaks nothing.
    let before = b.pos();
    b.net.command(Cmd::Travel(100_000, 5));
    b.net.command(Cmd::Swap(9999, 0));
    b.net.command(Cmd::Mark(cavaria::sim::game::MarkKind::Clear, (i32::MIN, 0), (i32::MAX, 799)));
    b.net.command(Cmd::Temper(60_000));
    play(&mut [&mut a, &mut b], 20, |_, _| Input::default());
    assert!(b.pos().distance(before) < 1.0, "no teleporting");

    let down = (a.net.bytes_in.load(std::sync::atomic::Ordering::Relaxed)) as f64;
    println!("Ada received {:.0} KB in all", down / 1e3);

    // Bo leaves: their Kin goes back to the colony, and Ada sees them working again.
    b.net.leave();
    play(&mut [&mut a], 30, |_, _| Input::default());
    assert!(a.sees(idb).is_some(), "Bo's Kin is back among the colony");
    a.net.leave();
    srv.stop();
    let g = save::load(&data.join("shared.cav")).expect("the server saved on stopping");
    assert!(g.kin.iter().any(|k| k.id == idb), "Bo's Kin was saved with the colony");
    assert!(g.ext.guests.is_empty());
    let _ = std::fs::remove_dir_all(&data);
}

/// A guest's blows look and sound as they would alone: each blow sparks once, at once, as their
/// own; the block breaks and what it gives comes to their pack, with the pickup shown to them
/// only. The host nearby sees the blows as a neighbour's.
#[test]
fn a_guest_digging_gets_what_a_player_alone_gets() {
    let (srv, data) = server("guestfx");
    let mut a = Player::join(srv.addr, "Ada");
    let mut b = Player::join(srv.addr, "Bo");
    play(&mut [&mut a, &mut b], 30, |_, _| Input::default());
    let ((x, y), aim) = diggable(&b.game).expect("something for Bo to dig");
    let was = b.game.world.get(x, y);
    let (mut fa, mut fb) = (vec![], vec![]);
    let mut cracked = false;
    let mut next = Instant::now();
    let start = Instant::now();
    while b.game.world.get(x, y) == was {
        assert!(start.elapsed() < Duration::from_secs(45), "the tile at {x},{y} never broke");
        for (i, p) in [&mut a, &mut b].into_iter().enumerate() {
            p.net.poll(&mut p.game);
            let dig = Input { main: true, main_hit: true, aim, ..Default::default() };
            let inp = if i == 1 { dig } else { Input::default() };
            p.net.input(&mut p.game, &inp, p.sel);
            let fx = std::mem::take(&mut p.game.fx);
            if i == 0 { fa.extend(fx) } else { fb.extend(fx) }
        }
        cracked |= b.game.world.damage.contains_key(&(x, y));
        next += Duration::from_secs_f32(DT);
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    play(&mut [&mut a, &mut b], 30, |_, _| Input::default());
    fb.append(&mut b.game.fx);
    let at = vec2(x as f32 + 0.5, y as f32 + 0.5);
    let near = |p: Vec2| p.distance(at) < 0.1;
    let mine_strikes =
        fb.iter().filter(|f| matches!(f, Fx::Strike { at, mine: true, .. } if near(*at))).count();
    assert!(mine_strikes >= 1, "Bo saw no blow of their own");
    assert!(fb.iter().any(|f| matches!(f, Fx::Break { at, mine: true, .. } if near(*at))), "Bo saw no break");
    assert!(fb.iter().any(|f| matches!(f, Fx::Got { .. })), "Bo was not shown the pickup");
    assert!(cracked, "Bo saw no crack while digging");
    // No blow twice: shown ahead, the server's copy is left out.
    let blows = start.elapsed().as_secs_f32() * cavaria::sim::player::SWINGS * 1.6 + 2.0;
    assert!(mine_strikes as f32 <= blows, "{mine_strikes} blows heard in {:?}", start.elapsed());
    assert!(!fa.iter().any(|f| matches!(f, Fx::Got { .. })), "Ada was shown Bo's pickup");
    assert!(
        !fa.iter().any(
            |f| matches!(f, Fx::Strike { at, mine: true, .. } | Fx::Break { at, mine: true, .. } if near(*at))
        ),
        "Ada heard Bo's blows as her own"
    );
    a.net.leave();
    b.net.leave();
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn bandwidth_per_player_is_modest() {
    let (srv, data) = server("bw");
    let mut a = Player::join(srv.addr, "Ada");
    let mut b = Player::join(srv.addr, "Bo");
    play(&mut [&mut a, &mut b], 30, |_, _| Input::default());
    let at = a.net.bytes_in.load(std::sync::atomic::Ordering::Relaxed);
    // Five seconds of walking about.
    play(&mut [&mut a, &mut b], 300, |i, g| Input {
        x: if (g.tick / 90 + i as u64).is_multiple_of(2) { 1.0 } else { -1.0 },
        ..Default::default()
    });
    let kbs = (a.net.bytes_in.load(std::sync::atomic::Ordering::Relaxed) - at) as f64 / 5.0 / 1e3;
    println!("one player receives {kbs:.1} KB/s while two walk about");
    // Deltas and quantised state keep it to a few KB/s.
    assert!(kbs < 8.0, "{kbs:.1} KB/s");
    a.net.leave();
    b.net.leave();
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn wrong_protocol_and_huge_frames_are_turned_away() {
    let (srv, data) = server("guard");
    // A client from a version too old to understand is told why.
    let mut s = TcpStream::connect(srv.addr).unwrap();
    let hello =
        Up::Hello { protocol: OLDEST - 1, version: "0.1".into(), name: "Old".into(), token: 0, more: vec![] };
    s.write_all(&net::frame(&hello)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let f = net::read_frame(&mut BufReader::new(&s), net::MAX_DOWN, true).unwrap();
    match net::decode::<Down>(&f).unwrap() {
        Down::Refused(Refusal::Version { server, protocol }) => {
            assert_eq!((server.as_str(), protocol), (net::VERSION, PROTOCOL));
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    // A frame claiming to be a gigabyte closes the connection without the server allocating it.
    let mut s = TcpStream::connect(srv.addr).unwrap();
    s.write_all(&(1u32 << 30).to_le_bytes()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    let mut buf = [0u8; 16];
    let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
    assert_eq!(n, 0, "the server hung up");
    // And the server still welcomes real players afterwards.
    let p = Player::join(srv.addr, "Ada");
    assert!(p.net.closed.is_none());
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn server_lists_ask_and_names_are_unique() {
    let (srv, data) = server("names");
    let addr = srv.addr.to_string();
    let st = remote::status(&addr).expect("status");
    assert_eq!((st.players, st.max, st.protocol), (0, 8, PROTOCOL));
    assert!(!st.name.is_empty());
    let a = Player::join(srv.addr, "Ada");
    // Someone else (no session token) may not take a name in use, whatever the case.
    assert_eq!(hello(srv.addr, "ada", 0), Some(Refusal::NameTaken), "names are unique, whatever the case");
    // Joining in the background, as a menu does.
    let mut j = remote::join(&addr, "Bo");
    let start = Instant::now();
    let r = loop {
        if let Some(r) = j.poll() {
            break r;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut bo = r.expect("joined in the background");
    bo.remote.leave();
    assert_eq!(remote::connect(&addr, "<script>").err(), Some(JoinError::BadName));
    // The server learns that Bo has left when it next listens, a moment later on a busy machine.
    let start = Instant::now();
    while remote::status(&addr).unwrap().players != 1 {
        assert!(start.elapsed() < Duration::from_secs(5), "Bo has left and still counts");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(remote::connect("127.0.0.1:1", "Bo").err(), Some(JoinError::Unreachable(_))));
    // Cancelling a join leaves nobody half-joined behind.
    remote::join(&addr, "Cy").cancel();
    std::thread::sleep(Duration::from_millis(300));
    let b = Player::join(srv.addr, "Cy");
    assert!(b.net.closed.is_none() && a.net.closed.is_none());
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

/// Greets the server by hand as `name` with `token`; the refusal, if it refused.
fn hello(addr: SocketAddr, name: &str, token: u64) -> Option<Refusal> {
    let mut s = TcpStream::connect(addr).unwrap();
    let hello = Up::Hello {
        protocol: PROTOCOL,
        version: net::VERSION.into(),
        name: name.into(),
        token,
        more: vec![],
    };
    s.write_all(&net::frame(&hello)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let f = net::read_frame(&mut BufReader::new(&s), net::MAX_DOWN, true).unwrap();
    match net::decode::<Down>(&f).unwrap() {
        Down::Refused(r) => Some(r),
        _ => None,
    }
}

/// A server on a world that `make` prepared.
fn server_with(name: &str, make: impl FnOnce(&mut Game)) -> (Handle, PathBuf) {
    let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let mut g = Game::new(7);
    make(&mut g);
    std::fs::write(data.join("shared.cav"), save::encode(&g)).unwrap();
    let cfg = Config {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        world: "shared".into(),
        seed: 7,
        data: data.clone(),
        log: false,
        ..Config::default()
    };
    (start(cfg).expect("server starts"), data)
}

#[test]
fn guests_go_as_deep_as_anyone() {
    let deep = 6_000;
    let (srv, data) = server_with("deep", |g| {
        let x = 40;
        // A small room in solid rock. Creatures appear in open space 24 tiles or more from a player,
        // and one that hits hard would send them home in the middle of this.
        for xx in [x - 70, x + 70] {
            g.world.ensure(cavaria::sim::world::region_of(xx, deep));
        }
        for y in deep - 50..=deep + 50 {
            for xx in x - 70..=x + 70 {
                let room = (xx - x).abs() <= 10 && (deep - 8..=deep + 3).contains(&y);
                let open = if y > deep { tile::DIRT } else { tile::AIR };
                g.world.put(xx, y, if room { open } else { tile::STILLSTONE });
                g.world.set_liquid(xx, y, 0, false);
            }
        }
        g.world.put(x, deep, tile::WAYSTONE);
        g.player.body.pos = vec2(40.5, 6_001.0);
        g.keep_world();
        let (hx, hy) = g.home_spot();
        g.player.body.pos = vec2(hx as f32 + 0.5, hy as f32 + 1.0);
        g.next_tide = 9_999;
    });
    let mut a = Player::join(srv.addr, "Ada");
    let mut b = Player::join(srv.addr, "Bo");
    play(&mut [&mut a, &mut b], 200, |_, _| Input::default());
    // Bo is a guest. They travel to the waystone far below, while Ada stays at home.
    b.net.command(Cmd::Travel(40, deep));
    play(&mut [&mut a, &mut b], 60, |_, _| Input::default());
    assert!(b.pos().y > 5_990.0, "Bo is at {}", b.pos());
    assert!(a.pos().y < 200.0);
    a.net.command(Cmd::Travel(40, deep));
    play(&mut [&mut a, &mut b], 60, |_, _| Input::default());
    // Both walk there exactly as they would at home, and see each other do it.
    let from = b.pos();
    let at = a.net.bytes_in.load(std::sync::atomic::Ordering::Relaxed);
    play(&mut [&mut a, &mut b], 300, |i, g| Input {
        x: if (g.tick / 60 + i as u64).is_multiple_of(2) { 1.0 } else { -1.0 },
        ..Default::default()
    });
    let kbs = (a.net.bytes_in.load(std::sync::atomic::Ordering::Relaxed) - at) as f64 / 5.0 / 1e3;
    println!("one player receives {kbs:.1} KB/s at row {deep}");
    assert!(kbs < 8.0, "{kbs:.1} KB/s");
    play(&mut [&mut a, &mut b], 40, |_, _| Input::default());
    let seen = a.sees(b.me()).expect("Ada sees Bo");
    assert!(seen.distance(b.pos()) < 0.5, "Ada sees Bo at {seen}, Bo is at {} from {from}", b.pos());
    // Bo digs, and the hole is in both copies of the world.
    let ((x, y), aim) = diggable(&b.game).expect("something to dig");
    let start = Instant::now();
    while b.game.world.get(x, y) != tile::AIR || a.game.world.get(x, y) != tile::AIR {
        assert!(start.elapsed() < Duration::from_secs(30), "the tile at {x},{y} never broke");
        play(&mut [&mut a, &mut b], 20, |i, _| {
            if i == 1 {
                Input { main: true, main_hit: true, aim, ..Default::default() }
            } else {
                Input::default()
            }
        });
    }
    a.net.leave();
    b.net.leave();
    srv.stop();
    let mut g = save::load(&data.join("shared.cav")).expect("the server saved on stopping");
    g.world.ensure(cavaria::sim::world::region_of(x, y));
    assert_eq!(g.world.get(x, y), tile::AIR, "and it is still there in the save");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn losing_everyone_on_a_server_does_not_end_it() {
    // Nobody but the two players, and a pool of lava where they arrive.
    let (srv, data) = server_with("wipe", |g| {
        g.kin.clear();
        let (hx, hy) = g.home_spot();
        for x in hx - 12..=hx + 12 {
            for y in hy - 3..=hy + 1 {
                let edge = (x - hx).abs() == 12 || y == hy + 1;
                g.world.put(x, y, if edge { tile::STILLSTONE } else { tile::AIR });
                g.world.set_liquid(x, y, if edge { 0 } else { 100 }, !edge);
            }
        }
        g.stores.add(cavaria::sim::db::item::COPPER_BAR, 33);
    });
    let mut a = Player::join(srv.addr, "Ada");
    let mut b = Player::join(srv.addr, "Bo");
    let (ida, idb) = (a.me(), b.me());
    let start = Instant::now();
    let steers = |p: &Player| p.game.ext.me.as_ref().map(|m| m.id);
    let mut quiet = 0;
    loop {
        play(&mut [&mut a, &mut b], 20, |_, _| Input::default());
        quiet += usize::from(steers(&a).is_none() && steers(&b).is_none());
        let new = |p: &Player, old: u32| steers(p).is_some_and(|i| i != old);
        if quiet > 0 && new(&a, ida) && new(&b, idb) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(90), "{:?} {:?}, {quiet}", steers(&a), steers(&b));
    }
    assert!(quiet >= 30, "a quiet while before the wanderers come: {quiet}");
    assert_ne!(steers(&a), steers(&b));
    assert!(!a.game.ended && a.net.closed.is_none() && b.net.closed.is_none());
    assert_eq!(a.game.stores.get(cavaria::sim::db::item::COPPER_BAR), 33, "the Stores wait");
    // Someone new can still join.
    let mut c = Player::join(srv.addr, "Cy");
    assert!(steers(&c).is_some());
    a.net.leave();
    b.net.leave();
    c.net.leave();
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}
