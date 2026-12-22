//! Sessions over bad links: reconnecting takes the old seat back, silence drops a dead client,
//! and play holds up through a slow, jittery link that also drops out.
// Small counts and jitter fractions for a test link.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
use cavaria::net::remote::{self, JoinError, Link, Remote};
use cavaria::net::{self, Down, Refusal};
use cavaria::sim::body::DT;
use cavaria::sim::game::Game;
use cavaria::sim::player::Input;
use cavaria_server::{Config, Handle, start};
use std::io::{BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn server(name: &str, cfg: Config) -> (Handle, PathBuf) {
    let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let cfg = Config {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        world: "shared".into(),
        seed: 7,
        data: data.clone(),
        log: false,
        ..cfg
    };
    (start(cfg).expect("server starts"), data)
}

/// Plays one tick of `input` for each player and waits for the next tick.
fn tick(ps: &mut [(&mut Remote, &mut Game)], input: &Input, next: &mut Instant) {
    for (r, g) in ps.iter_mut() {
        r.poll(g);
        g.fx.clear();
        r.input(g, input, 0);
        r.smooth(g, DT);
    }
    *next += Duration::from_secs_f32(DT);
    if let Some(d) = next.checked_duration_since(Instant::now()) {
        std::thread::sleep(d);
    }
}
fn play(r: &mut Remote, g: &mut Game, ticks: u32, input: &Input) {
    let mut next = Instant::now();
    for _ in 0..ticks {
        tick(&mut [(r, g)], input, &mut next);
    }
}

#[test]
fn reconnecting_takes_over_the_old_seat() {
    let (srv, data) = server("resume", Config::default());
    let s = remote::connect(&srv.addr.to_string(), "Ada").expect("join");
    let (mut r, mut g) = (s.remote, s.game);
    play(&mut r, &mut g, 30, &Input::default());
    let me = g.ext.me.as_ref().unwrap().id;
    let pack: Vec<_> = g.player.bag.0.clone();
    let peer = r.peer;
    // The network fails without a goodbye. The client notices, and comes back by itself with
    // its session token, at once, instead of being told its own name is taken.
    r.break_link();
    let start = Instant::now();
    let mut saw_reconnecting = false;
    loop {
        play(&mut r, &mut g, 1, &Input::default());
        saw_reconnecting |= matches!(r.link(), Link::Reconnecting(_));
        if saw_reconnecting && r.link() == Link::Live {
            break;
        }
        assert!(r.closed.is_none(), "{:?}", r.closed);
        assert!(start.elapsed() < Duration::from_secs(5), "back within seconds: {:?}", r.link());
    }
    play(&mut r, &mut g, 20, &Input::default());
    assert_eq!(g.ext.me.as_ref().unwrap().id, me, "the same Kin");
    assert_eq!(r.peer, peer, "the same seat");
    assert_eq!(format!("{:?}", g.player.bag.0), format!("{pack:?}"), "the same pack");
    assert_eq!(srv.stats.players.load(Ordering::Relaxed), 1);
    assert_eq!(srv.stats.away.load(Ordering::Relaxed), 0, "no stale seat left behind");
    // Joining again by hand from the same game does the same.
    let again = remote::connect(&srv.addr.to_string(), "ada").expect("the same person may come back");
    assert_eq!(again.game.ext.me.as_ref().unwrap().id, me);
    play(&mut r, &mut g, 30, &Input::default());
    assert!(matches!(r.link(), Link::Closed(ref why) if why.contains("elsewhere")), "{:?}", r.link());
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_silent_client_is_dropped_and_its_name_freed() {
    let cfg =
        Config { timeout: Duration::from_millis(800), hold: Duration::from_millis(800), ..Config::default() };
    let (srv, data) = server("silent", cfg);
    // A client that greets, takes the world, and then says nothing at all (a frozen machine, a
    // cable pulled out): no frames, no goodbye, the socket still open.
    let mut s = TcpStream::connect(srv.addr).unwrap();
    let hello = net::Up::Hello {
        protocol: net::PROTOCOL,
        version: net::VERSION.into(),
        name: "Zed".into(),
        token: 0,
    };
    s.write_all(&net::frame(&hello)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let f = net::read_frame(&mut BufReader::new(&s), net::MAX_DOWN, true).unwrap();
    assert!(matches!(net::decode::<Down>(&f).unwrap(), Down::Welcome { .. }));
    // Counted in first: on a busy machine the welcome can be here before the count is.
    let start = Instant::now();
    while srv.stats.players.load(Ordering::Relaxed) == 0 {
        assert!(start.elapsed() < Duration::from_secs(3), "the silent client never joined");
        std::thread::yield_now();
    }
    let start = Instant::now();
    while srv.stats.players.load(Ordering::Relaxed) > 0 {
        assert!(start.elapsed() < Duration::from_secs(3), "the silent client was dropped");
        std::thread::sleep(Duration::from_millis(20));
    }
    let dropped = start.elapsed();
    while srv.stats.away.load(Ordering::Relaxed) > 0 {
        assert!(start.elapsed() < Duration::from_secs(4), "its seat was let go");
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("silent client dropped after {dropped:?}, seat freed after {:?}", start.elapsed());
    // Someone else may now use the name.
    let b = remote::connect(&srv.addr.to_string(), "Zed").expect("the name is free again");
    assert!(b.game.ext.me.is_some(), "and steers someone");
    assert_eq!((srv.stats.players.load(Ordering::Relaxed), srv.stats.away.load(Ordering::Relaxed)), (1, 0));
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn another_person_cannot_take_a_name_in_use_and_versions_are_explained() {
    let (srv, data) = server("names2", Config::default());
    let a = remote::connect(&srv.addr.to_string(), "Ada").unwrap();
    assert_eq!(raw_hello(srv.addr, "ADA", 12345), Some(Refusal::NameTaken), "a wrong token is someone else");
    // A player of another version, whose greeting has another shape after the protocol: told plainly.
    let mut other = vec![0u8, 9, 5];
    other.extend(b"9.0.0");
    other.push(3);
    other.extend(b"Eve");
    let mut f = ((other.len() + 1) as u32).to_le_bytes().to_vec();
    f.push(0);
    f.extend(other);
    match raw(srv.addr, &f) {
        Some(Refusal::Version { server, protocol }) => {
            assert_eq!((server.as_str(), protocol), (net::VERSION, net::PROTOCOL));
            let msg = JoinError::from(Refusal::Version { server: "9.0.0".into(), protocol: 9 }).to_string();
            assert!(msg.starts_with("Server is v9.0.0"), "{msg}");
        }
        other => panic!("expected a version refusal, got {other:?}"),
    }
    drop(a);
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

fn raw_hello(addr: SocketAddr, name: &str, token: u64) -> Option<Refusal> {
    let hello =
        net::Up::Hello { protocol: net::PROTOCOL, version: net::VERSION.into(), name: name.into(), token };
    raw(addr, &net::frame(&hello))
}
fn raw(addr: SocketAddr, frame: &[u8]) -> Option<Refusal> {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(frame).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let f = net::read_frame(&mut BufReader::new(&s), net::MAX_DOWN, true).ok()?;
    match net::decode::<Down>(&f).ok()? {
        Down::Refused(r) => Some(r),
        _ => None,
    }
}

/// A bad link in this process: every byte is held back `delay` plus up to `jitter`, in order
/// (as TCP delivers them after a loss), and `cut` drops every connection at once.
struct Proxy {
    addr: SocketAddr,
    cut: Arc<AtomicBool>,
    socks: Arc<Mutex<Vec<TcpStream>>>,
}
impl Proxy {
    fn new(to: SocketAddr, delay: Duration, jitter: Duration) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let cut = Arc::new(AtomicBool::new(false));
        let socks = Arc::new(Mutex::new(vec![]));
        let keep = socks.clone();
        std::thread::spawn(move || {
            for c in listener.incoming() {
                let Ok(a) = c else { continue };
                let Ok(b) = TcpStream::connect(to) else { continue };
                a.set_nodelay(true).ok();
                b.set_nodelay(true).ok();
                keep.lock().unwrap().extend([a.try_clone().unwrap(), b.try_clone().unwrap()]);
                pump(a.try_clone().unwrap(), b.try_clone().unwrap(), delay, jitter, 1);
                pump(b, a, delay, jitter, 2);
            }
        });
        Proxy { addr, cut, socks }
    }
    fn cut(&self) {
        self.cut.store(true, Ordering::SeqCst);
        for s in self.socks.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}
fn pump(mut from: TcpStream, mut to: TcpStream, delay: Duration, jitter: Duration, seed: u32) {
    let (tx, rx) = channel::<(Instant, Vec<u8>)>();
    std::thread::spawn(move || {
        let mut rng = seed.wrapping_mul(2_654_435_761) | 1;
        let mut last = Instant::now();
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let j = jitter.mul_f32((rng % 1000) as f32 / 1000.0);
            last = last.max(Instant::now() + delay + j);
            if tx.send((last, buf[..n].to_vec())).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        while let Ok((at, b)) = rx.recv() {
            if let Some(d) = at.checked_duration_since(Instant::now()) {
                std::thread::sleep(d);
            }
            if to.write_all(&b).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Both);
    });
}

#[test]
fn play_holds_up_on_a_slow_jittery_link_that_drops_out() {
    let (srv, data) = server("badnet", Config::default());
    // 120 ms each way, plus up to 60 ms of jitter: a 240 to 360 ms round trip.
    let proxy = Proxy::new(srv.addr, Duration::from_millis(120), Duration::from_millis(60));
    let s = remote::connect(&proxy.addr.to_string(), "Far").expect("join through the proxy");
    let (mut r, mut g) = (s.remote, s.game);
    play(&mut r, &mut g, 60, &Input::default());
    // Walking answers at once: the very first tick moves us, long before the server could.
    let from = g.player.body.pos;
    let right = Input { x: 1.0, ..Default::default() };
    play(&mut r, &mut g, 1, &right);
    assert!(g.player.body.pos.x > from.x, "moved on the first tick, without waiting a round trip");
    play(&mut r, &mut g, 90, &right);
    play(&mut r, &mut g, 60, &Input::default());
    let (here, there) = (g.player.body.pos, r.confirmed().unwrap());
    assert!(here.x > from.x + 3.0, "walked: {from} to {here}");
    assert!(here.distance(there) < 0.05, "the guess and the server agree once settled: {here} vs {there}");
    assert!(r.corrections < 20, "few corrections on a jittery link: {}", r.corrections);
    let ping = r.ping().expect("ping measured");
    assert!((220..900).contains(&ping), "ping {ping} ms");
    println!("through the proxy: ping {ping} ms, {} corrections", r.corrections);
    // The link drops. The game keeps the world on screen, says it is reconnecting, and is back.
    let me = g.ext.me.as_ref().unwrap().id;
    proxy.cut();
    let start = Instant::now();
    let mut saw = false;
    loop {
        play(&mut r, &mut g, 1, &Input::default());
        saw |= matches!(r.link(), Link::Reconnecting(_));
        if saw && r.link() == Link::Live {
            break;
        }
        assert!(r.closed.is_none(), "{:?}", r.closed);
        assert!(start.elapsed() < Duration::from_secs(10), "reconnected: {:?}", r.link());
    }
    assert_eq!(g.ext.me.as_ref().unwrap().id, me, "the same Kin after the drop");
    r.leave();
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn an_empty_server_sleeps_and_saves_only_what_changed() {
    let cfg = Config { autosave: Duration::from_millis(100), ..Config::default() };
    let (srv, data) = server("sleepy", cfg);
    std::thread::sleep(Duration::from_millis(800));
    let s = &srv.stats;
    assert_eq!(s.ticks.load(Ordering::Relaxed), 0, "no ticks with nobody here");
    assert!(s.wakes.load(Ordering::Relaxed) <= 1, "no timers: {} wakes", s.wakes.load(Ordering::Relaxed));
    assert_eq!(s.saves.load(Ordering::Relaxed), 0, "nothing changed, nothing saved");
    let j = remote::connect(&srv.addr.to_string(), "Ada").unwrap();
    let (mut r, mut g) = (j.remote, j.game);
    play(&mut r, &mut g, 30, &Input::default());
    r.leave();
    std::thread::sleep(Duration::from_millis(400));
    let (ticks, saves, wakes) =
        (s.ticks.load(Ordering::Relaxed), s.saves.load(Ordering::Relaxed), s.wakes.load(Ordering::Relaxed));
    assert!(ticks > 0 && saves >= 1, "played and saved: {ticks} ticks, {saves} saves");
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(s.ticks.load(Ordering::Relaxed), ticks, "stopped ticking when the last player left");
    assert_eq!(s.saves.load(Ordering::Relaxed), saves, "and saves no more");
    assert_eq!(s.wakes.load(Ordering::Relaxed), wakes, "and sleeps");
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_newcomer_drops_in_on_every_screen_and_a_comeback_only_hops() {
    use cavaria::sim::arrive::{Style, guest_color};
    use cavaria::sim::game::Fx;
    let (srv, data) = server("arrive", Config::default());
    let a = remote::connect(&srv.addr.to_string(), "Ada").unwrap();
    let (mut ra, mut ga) = (a.remote, a.game);
    play(&mut ra, &mut ga, 30, &Input::default());
    let b = remote::connect(&srv.addr.to_string(), "Bo").unwrap();
    let (mut rb, mut gb) = (b.remote, b.game);
    let bo = gb.ext.me.as_ref().unwrap().id;
    // Effects are taken out each tick by `tick`, so look at them as they come.
    let (mut seen_a, mut seen_b, mut held) = (None, None, false);
    let mut next = Instant::now();
    let walk = Input { x: 1.0, ..Default::default() };
    let from = gb.player.body.pos;
    // At least a second of play, and more on a slow machine until both screens saw the landing.
    for tick in 0..300 {
        if tick >= 60 && seen_a.is_some() && seen_b.is_some() {
            break;
        }
        for (r, g, seen, mine) in
            [(&mut ra, &mut ga, &mut seen_a, false), (&mut rb, &mut gb, &mut seen_b, true)]
        {
            r.poll(g);
            for f in &g.fx {
                if let Fx::Arrive { id, style, color, tag, .. } = f
                    && *id == bo
                {
                    *seen = Some((*style, *color, tag.clone()));
                }
            }
            g.fx.clear();
            held |= mine && g.landing();
            r.input(g, &walk, 0);
            r.smooth(g, DT);
        }
        next += Duration::from_secs_f32(DT);
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    let want = Some((Style::Guest, guest_color(bo), "Bo".to_string()));
    assert_eq!(seen_a, want, "the other player sees Bo drop in, in Bo's colour");
    assert_eq!(seen_b, want, "and so does Bo");
    assert!(held, "Bo's own screen holds the controls while landing");
    assert!(gb.player.body.pos.x > from.x, "and lets go after");
    let seat = ga.ext.seats.iter().find(|s| s.kin == bo).expect("Bo has a seat");
    assert_eq!(seat.color, guest_color(bo), "the name tag has the same colour");
    // Bo's link drops and comes back: a small hop, not the whole landing again.
    rb.break_link();
    let mut back = None;
    let start = Instant::now();
    while back.is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "Bo came back");
        ra.poll(&mut ga);
        for f in &ga.fx {
            if let Fx::Arrive { id, style, .. } = f
                && *id == bo
            {
                back = Some(*style);
            }
        }
        ga.fx.clear();
        ra.input(&mut ga, &Input::default(), 0);
        play(&mut rb, &mut gb, 1, &Input::default());
    }
    assert_eq!(back, Some(Style::Hop));
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}
