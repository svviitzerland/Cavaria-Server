//! Talk, commands and keepers on a real server on 127.0.0.1, over TCP from this process.
use cavaria::net::remote::{self, Link, Remote};
use cavaria::net::{self, Down, PROTOCOL, Up};
use cavaria::sim::body::DT;
use cavaria::sim::db::item;
use cavaria::sim::game::{Cmd, Fx, Game};
use cavaria::sim::player::Input;
use cavaria::sim::talk::Way;
use cavaria_server::{Config, Handle, start};
use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Player {
    name: String,
    net: Remote,
    game: Game,
    /// What reached this screen: "Bo> hi" for words to everybody, "Bo>> hi" for words to one,
    /// ">>Bo hi" for one's own, "= " and "! " for answers.
    heard: Vec<String>,
}
impl Player {
    fn join(addr: SocketAddr, name: &str) -> Player {
        let s = remote::connect(&addr.to_string(), name).expect("join");
        Player { name: name.into(), net: s.remote, game: s.game, heard: vec![] }
    }
    fn say(&mut self, line: &str) {
        self.net.command(Cmd::Say(line.into()));
    }
    fn torches(&self) -> u32 {
        self.game.player.bag.count(item::TORCH)
    }
}

/// Everybody plays on until `done`, or for five seconds.
fn until(ps: &mut [&mut Player], what: &str, done: impl Fn(&[&mut Player]) -> bool) {
    let start = Instant::now();
    let mut next = Instant::now();
    while !done(ps) {
        let all: Vec<_> = ps.iter().map(|p| (&p.name, &p.heard)).collect();
        assert!(start.elapsed() < Duration::from_secs(8), "{what}: {all:?}");
        for p in ps.iter_mut() {
            p.net.poll(&mut p.game);
            p.net.input(&mut p.game, &Input::default(), 0);
            for f in p.game.fx.drain(..) {
                match f {
                    Fx::Said { name, text, way, .. } => p.heard.push(match way {
                        Way::Aloud => format!("{name}> {text}"),
                        Way::Quiet => format!("{name}>> {text}"),
                        Way::To(one) => format!(">>{one} {text}"),
                        Way::Server => format!("Server: {text}"),
                    }),
                    Fx::Answer { text, ok } => p.heard.push(format!("{} {text}", if ok { "=" } else { "!" })),
                    _ => {}
                }
            }
        }
        next += Duration::from_secs_f32(DT);
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
}
/// For so many ticks, whatever happens.
fn play(ps: &mut [&mut Player], ticks: u64) {
    let from = ps[0].game.tick;
    until(ps, "playing on", |ps| ps[0].game.tick >= from + ticks);
}
fn has(p: &Player, line: &str) -> bool {
    p.heard.iter().any(|h| h == line)
}

fn folder(name: &str) -> PathBuf {
    let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    data
}
fn config(data: &std::path::Path, keepers: &[&str]) -> Config {
    Config {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        world: "shared".into(),
        seed: 7,
        data: data.into(),
        log: false,
        keepers: keepers.iter().map(ToString::to_string).collect(),
        ..Config::default()
    }
}

#[test]
fn players_talk_and_a_tell_reaches_one_only() {
    let data = folder("talk");
    let srv = start(config(&data, &[])).expect("starts");
    let (mut a, mut b, mut c) =
        (Player::join(srv.addr, "Ada"), Player::join(srv.addr, "Bo"), Player::join(srv.addr, "Cy"));
    play(&mut [&mut a, &mut b, &mut c], 20);
    a.say("Hello, everybody!");
    let all = |ps: &[&mut Player], line: &str| ps.iter().all(|p| has(p, line));
    until(&mut [&mut a, &mut b, &mut c], "words for all", |ps| all(ps, "Ada> Hello, everybody!"));
    b.say("/tell ada there is silver below");
    until(&mut [&mut a, &mut b, &mut c], "a tell", |ps| has(ps[0], "Bo>> there is silver below"));
    b.say("/give torch 10");
    a.say("/who");
    let no = "! Only a keeper of this world can do that.";
    until(&mut [&mut a, &mut b, &mut c], "answers", |ps| has(ps[1], no) && ps[0].heard.len() == 3);
    play(&mut [&mut a, &mut b, &mut c], 30);
    assert_eq!(a.heard[2], "= 3 playing. Ada (you): at home. Bo: at home. Cy: at home.");
    assert_eq!(b.heard, ["Ada> Hello, everybody!", ">>Ada there is silver below", no]);
    assert_eq!(c.heard, ["Ada> Hello, everybody!"], "Cy hears neither the tell nor the answers");
    // On every screen the seats say who plays, and nobody is a keeper here.
    for p in [&a, &b, &c] {
        assert_eq!(p.game.someones().len(), 3);
        assert_eq!(p.game.someones().iter().filter(|s| s.me).map(|s| &s.name).collect::<Vec<_>>(), [&p.name]);
        assert!(!p.game.keeps(), "{}", p.name);
    }
    assert_eq!(c.game.help_typing("/tell b").list[0].line, "/tell Bo ");
    // Too much at once is stopped, and only for whoever does it.
    c.heard.clear();
    b.heard.clear();
    for i in 0..30 {
        c.say(&format!("line {i}"));
    }
    b.say("Easy, Cy.");
    until(&mut [&mut a, &mut b, &mut c], "a flood", |ps| {
        has(ps[2], "! Not so fast. Wait a moment.") && has(ps[2], "Bo> Easy, Cy.")
    });
    play(&mut [&mut a, &mut b, &mut c], 30);
    let lines = b.heard.iter().filter(|h| h.starts_with("Cy> line")).count();
    assert!((5..10).contains(&lines), "{lines} of 30 lines");
    // A line no honest game would send ends it.
    c.say(&"x".repeat(2000));
    let start = Instant::now();
    while c.net.link() == Link::Live {
        assert!(start.elapsed() < Duration::from_secs(5), "still in");
        c.net.poll(&mut c.game);
        std::thread::sleep(Duration::from_millis(10));
    }
    a.net.leave();
    b.net.leave();
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

/// Greets the server by hand with a wrong token, types `line` and gives the answer to it.
fn stranger(addr: SocketAddr, name: &str, line: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let hello = Up::Hello {
        protocol: PROTOCOL,
        version: net::VERSION.into(),
        name: name.into(),
        token: 0,
        more: vec![],
    };
    s.write_all(&net::frame(&hello)).unwrap();
    let mut from = BufReader::new(s.try_clone().unwrap());
    let mut next = || net::decode::<Down>(&net::read_frame(&mut from, net::MAX_DOWN, true).unwrap()).unwrap();
    assert!(matches!(next(), Down::Welcome { .. }));
    s.write_all(&net::frame(&Up::Cmd(Cmd::Say(line.into())))).unwrap();
    loop {
        if let Down::Tick(t) = next()
            && let Some(answer) = t.fx.iter().find_map(|f| match f {
                Fx::Answer { text, .. } => Some(text.clone()),
                _ => None,
            })
        {
            return answer;
        }
    }
}

#[test]
fn a_keeper_is_known_by_name_and_token_also_after_a_restart() {
    let data = folder("keepers");
    let srv = start(config(&data, &["Bo"])).expect("starts");
    let addr = srv.addr;
    let (mut a, mut b) = (Player::join(addr, "Ada"), Player::join(addr, "Bo"));
    play(&mut [&mut a, &mut b], 20);
    assert!(b.game.keeps(), "{:?}", b.game.ext.seats);
    assert!(!a.game.keeps(), "Ada was here first and is no keeper for that");
    let had = b.torches();
    b.say("/give torch 10");
    a.say("/give torch 10");
    until(&mut [&mut a, &mut b], "a keeper's command", |ps| {
        has(ps[1], "= 10 Torches for you.") && has(ps[0], "! Only a keeper of this world can do that.")
    });
    until(&mut [&mut a, &mut b], "the torches", |ps| ps[1].torches() == had + 10);
    // Named at the console while they play, and no longer.
    srv.console("keeper ada");
    until(&mut [&mut a, &mut b], "a new keeper", |ps| ps[0].game.keeps());
    srv.console("keeper Ada off");
    until(&mut [&mut a, &mut b], "no keeper any more", |ps| !ps[0].game.keeps());
    b.net.leave();
    play(&mut [&mut a], 30);
    // Somebody else under that name is not Bo.
    assert_eq!(stranger(addr, "Bo", "/give torch 10"), "Only a keeper of this world can do that.");
    a.net.leave();
    srv.stop();
    // The next day, without being named again, at the same address.
    let list = std::fs::read_to_string(data.join("shared.keepers")).expect("the list of keepers");
    assert!(list.starts_with("Bo = ") && list.lines().count() == 1, "{list:?}");
    let again = || start(Config { bind: addr, ..config(&data, &[]) });
    let asked = Instant::now();
    let srv = loop {
        match again() {
            Ok(s) => break s,
            // The old one lets go of its door a moment after it stopped.
            Err(e) => assert!(asked.elapsed() < Duration::from_secs(5), "starts again: {e}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut b = Player::join(addr, "Bo");
    b.say("/time night");
    until(&mut [&mut b], "still a keeper", |ps| {
        ps[0].heard.iter().any(|h| h.starts_with("= It is night, day "))
    });
    play(&mut [&mut b], 20);
    assert!(b.game.keeps() && !b.game.ext.seats.is_empty());
    b.net.leave();
    srv.stop();
    let g = cavaria::sim::save::load(&data.join("shared.cav")).expect("saved");
    assert!(g.ext.talk.used, "the world says that commands were used in it");
    let _ = std::fs::remove_dir_all(&data);
}

fn both(srv: &Handle) -> (Player, Player) {
    (Player::join(srv.addr, "Ada"), Player::join(srv.addr, "Bo"))
}

#[test]
fn the_console_reaches_the_players() {
    let data = folder("console");
    let srv = start(config(&data, &[])).expect("starts");
    let (mut a, mut b) = both(&srv);
    play(&mut [&mut a, &mut b], 20);
    srv.console("say Back in five minutes");
    let said = "Server: Back in five minutes";
    until(&mut [&mut a, &mut b], "the server speaks", |ps| ps.iter().all(|p| has(p, said)));
    let (ta, tb) = (a.torches(), b.torches());
    srv.console("give torch 5 bo");
    srv.console("give torch 7 ada");
    srv.console("time night");
    until(&mut [&mut a, &mut b], "torches for both", |ps| {
        ps[0].torches() == ta + 7 && ps[1].torches() == tb + 5 && ps.iter().all(|p| p.game.is_night())
    });
    srv.console("nonsense");
    srv.console("");
    srv.console("save");
    // Sent away, they stay away, and see why. The other plays on.
    srv.console("kick bo");
    until(&mut [&mut a, &mut b], "sent away", |ps| ps[1].net.closed.is_some());
    assert_eq!(b.net.closed.as_deref(), Some("You were sent away."));
    play(&mut [&mut a], 60);
    assert_eq!(a.game.someones().len(), 1, "{:?}", a.game.ext.seats);
    assert!(a.net.closed.is_none());
    // The one with the first Lantern can be sent away too.
    let mut b = Player::join(srv.addr, "Bo");
    play(&mut [&mut a, &mut b], 20);
    srv.console("kick ada");
    until(&mut [&mut a, &mut b], "the host too", |ps| ps[0].net.closed.is_some());
    play(&mut [&mut b], 60);
    assert!(b.net.closed.is_none());
    srv.console("stop");
    let start = Instant::now();
    while !srv.finished() {
        assert!(start.elapsed() < Duration::from_secs(10), "it stops");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(data.join("shared.cav").exists());
    let _ = std::fs::remove_dir_all(&data);
}
