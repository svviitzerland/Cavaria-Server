//! A server of a later version with a game of today: other tables, unknown messages, and the word
//! about versions before joining. The server is a process of its own, since tables count for all
//! of a program.
use cavaria::net::{self, Down, OLDEST, PROTOCOL, Refusal, Up, remote};
use cavaria::sim::db::{Station, db};
use cavaria::sim::game::Cmd;
use cavaria::sim::pack;
use cavaria::sim::player::Input;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Later {
    child: Child,
    addr: String,
    dir: std::path::PathBuf,
}
impl Later {
    fn start(name: &str, port: u16, tomorrow: bool) -> Later {
        let dir = std::env::temp_dir().join(format!("cavaria-versions-{name}-{}", std::process::id()));
        let mut c = Command::new(env!("CARGO_BIN_EXE_cavaria-server"));
        c.args(["--bind", "127.0.0.1", "--seed", "5", "--data"]).arg(&dir);
        c.env("CAVARIA_PORT", port.to_string()).env("CAVARIA_MOTD", "from tomorrow");
        if tomorrow {
            c.env("CAVARIA_TOMORROW", "1");
        }
        let child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the server starts");
        let s = Later { child, addr: format!("127.0.0.1:{port}"), dir };
        let until = Instant::now() + Duration::from_secs(20);
        while remote::ask(&s.addr).is_err() {
            assert!(Instant::now() < until, "the server never answered");
            std::thread::sleep(Duration::from_millis(50));
        }
        s
    }
    fn say(&mut self, line: &str) {
        let to = self.child.stdin.as_mut().expect("a console");
        writeln!(to, "{line}").expect("the console listens");
    }
}
impl Drop for Later {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A frame of bytes no message of today would make.
fn plain(b: &[u8]) -> Vec<u8> {
    let mut f = u32::try_from(b.len() + 1).expect("short").to_le_bytes().to_vec();
    f.push(0);
    f.extend(b);
    f
}

#[test]
fn a_game_of_today_plays_on_a_server_of_tomorrow() {
    let mut srv = Later::start("later", 47911, true);
    let (tiles, torch) = (db().tiles.len(), db().recipes.iter().find(|r| r.out == 16).map(|r| r.n));
    assert_eq!(torch, Some(3));
    let s = remote::connect(&srv.addr, "Ada").expect("another version is no reason to stay out");
    let (mut link, mut g) = (s.remote, s.game);
    // Its things have names, colours and rules here, also those of a kind this game never heard of.
    let d = db();
    assert_eq!(d.tiles.len(), tiles + 2);
    let (stone, lamp) = (&d.tiles[tiles], &d.tiles[tiles + 1]);
    assert!(stone.label == "Skystone" && stone.solid && stone.item.is_some());
    assert!(lamp.label == "Star Lamp" && !lamp.solid);
    let hook = d.items.iter().find(|i| i.name == "star_hook").expect("the hook");
    assert_eq!((hook.label.as_str(), hook.stack), ("Star Hook", 99));
    assert!(
        d.recipes.iter().any(|r| r.at == Station::Workbench && d.items[r.out as usize].name == "star_lamp")
    );
    assert_eq!(d.recipes.iter().find(|r| r.out == 16).map(|r| r.n), Some(1), "its torches are dearer");
    // They reach the pack, and what this game does not know how to say does not end the visit.
    srv.say("keeper Ada");
    srv.say("give skystone 5 Ada");
    let sky = d.items.iter().position(|i| i.name == "skystone").expect("skystone");
    let sky = u16::try_from(sky).expect("a small number");
    let until = Instant::now() + Duration::from_secs(10);
    while g.player.bag.count(sky) < 5 {
        assert!(Instant::now() < until && link.closed.is_none(), "{:?}", link.closed);
        link.poll(&mut g);
        g.fx.clear();
        link.input(&mut g, &Input::default(), 0);
        std::thread::sleep(Duration::from_millis(16));
    }
    link.command(Cmd::Craft(d.recipes.len() + 50, 1));
    // The world goes on, updates and all.
    let mut news = 0;
    while news < 20 {
        assert!(
            Instant::now() < until + Duration::from_secs(5) && link.closed.is_none(),
            "{:?}",
            link.closed
        );
        news += link.poll(&mut g);
        std::thread::sleep(Duration::from_millis(16));
    }
    link.leave();
    // Home again, everything is as it was.
    pack::own();
    assert_eq!(db().tiles.len(), tiles);
}

#[test]
fn strange_messages_are_passed_over_and_a_later_greeting_is_welcome() {
    let srv = Later::start("strange", 47912, false);
    let mut s = TcpStream::connect(&srv.addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    // A later game: a higher protocol, more in the greeting, and bytes after its end.
    let hello = Up::Hello {
        protocol: PROTOCOL + 7,
        version: "9.0.0".into(),
        name: "Later".into(),
        token: 0,
        more: vec![(900, vec![1, 2, 3])],
    };
    s.write_all(&net::frame(&hello)).unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    let first = net::decode(&net::read_frame(&mut r, net::MAX_DOWN, true).unwrap()).unwrap();
    let Down::Welcome { protocol, version, .. } = first else { panic!("not let in") };
    assert_eq!((protocol, version.as_str()), (PROTOCOL, net::VERSION));
    for _ in 0..5 {
        // A command and a message no server of today knows.
        for odd in [&[2u8, 200, 1, 7][..], &[77, 1, 2][..]] {
            s.write_all(&plain(odd)).unwrap();
        }
        s.write_all(&net::frame(&Up::Ping(3))).unwrap();
    }
    let mut pongs = 0;
    while pongs < 5 {
        let b = net::read_frame(&mut r, net::MAX_DOWN, true).expect("still welcome");
        pongs += usize::from(matches!(net::decode::<Down>(&b), Ok(Down::Pong(3))));
    }
}

#[test]
fn a_game_too_old_is_told_so_and_the_list_knows_before_joining() {
    let srv = Later::start("old", 47913, false);
    let a = remote::ask(&srv.addr).unwrap();
    assert_eq!((a.status.protocol, a.oldest, a.trouble()), (PROTOCOL, OLDEST, None));
    assert_eq!(a.status.motd, "from tomorrow", "settings come from the environment too");
    // The greeting as 0.2.1 wrote it.
    let mut b = vec![0u8, 3, 5];
    b.extend(b"0.2.1");
    b.extend([3, b'A', b'd', b'a', 0]);
    let mut s = TcpStream::connect(&srv.addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(&plain(&b)).unwrap();
    let got = net::decode(&net::read_frame(&mut BufReader::new(s), net::MAX_DOWN, true).unwrap()).unwrap();
    let Down::Refused(Refusal::Version { server, protocol }) = got else { panic!("let in") };
    assert_eq!((server.as_str(), protocol), (net::VERSION, PROTOCOL));
}

#[cfg(unix)]
#[test]
fn a_stop_signal_saves_first() {
    let mut srv = Later::start("signal", 47914, false);
    let out = srv.child.stdout.take().unwrap();
    let ok = Command::new("kill").args(["-TERM", &srv.child.id().to_string()]).status().unwrap();
    assert!(ok.success());
    let lines: Vec<String> = BufReader::new(out).lines().map_while(Result::ok).collect();
    assert!(lines.iter().any(|l| l.ends_with("stopped")), "{lines:?}");
    assert!(srv.child.wait().unwrap().success());
    assert!(srv.dir.join("world.cav").exists());
}
