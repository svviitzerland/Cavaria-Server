//! The real server and real players in one process, tick by tick, with neither a clock nor a socket between
//! them, so every run is the same. Each line has a delay and a width of its own.
#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::cast_sign_loss)] // bytes of one line
use super::{
    Arc, AtomicUsize, BufReader, Config, Down, Ev, Fx, Game, HashMap, HashSet, Input, Instant, Keepers,
    Mutex, Ordering, Receiver, Rk, Server, ServerStatus, Stats, TcpListener, TcpStream, Up, VecDeque,
    channel, net, save,
};
use cavaria::net::remote::Remote;
use cavaria::sim::player::Player as Body;
use std::collections::BTreeMap;

/// A link without its two threads: its number, what goes out on it, and how much of that waits.
pub type Out = (u32, Receiver<Arc<Vec<u8>>>, Arc<AtomicUsize>);
/// What the server leaves here instead of on sockets.
#[derive(Default)]
pub struct Bench {
    pub links: Vec<Out>,
    /// The effects of the world made in the last tick.
    pub fx: Vec<Fx>,
}
/// What the system's own buffers take before the writer has to wait.
const SOCKET: usize = 128 * 1024;

pub struct Player {
    pub id: u32,
    pub name: String,
    pub token: u64,
    pub remote: Remote,
    pub game: Game,
    /// The world has arrived.
    pub joined: bool,
    conn: u32,
    out: Receiver<Arc<Vec<u8>>>,
    queued: Arc<AtomicUsize>,
    /// Frames on the way down: the tick each was sent, how much of it is still to come.
    down: VecDeque<(u64, Arc<Vec<u8>>, usize)>,
    up: VecDeque<(u64, Up)>,
    /// Ticks a message is on its way, each way.
    pub lag: u64,
    /// Bytes a tick that fit through; 0 for no limit.
    pub width: f64,
    room: f64,
    /// Bytes arrived in all, and by kind of message: how many, bytes on the wire.
    pub bytes: u64,
    pub kinds: BTreeMap<String, (u64, u64)>,
    /// Bytes arrived in each second since joining.
    pub seconds: Vec<u32>,
    pub welcome: usize,
    pub welcome_raw: usize,
    pub joined_at: u64,
    /// Everything their side showed since it was last emptied.
    pub fx: Vec<Fx>,
    pub gone: Option<String>,
    /// Their end of the socket that nothing is sent on.
    _far: TcpStream,
}

pub struct Lab {
    s: Server,
    door: TcpListener,
    pub players: Vec<Player>,
    pub now: u64,
    /// The effects of the world made in the last tick.
    pub made: Vec<Fx>,
}

impl Lab {
    pub fn new(game: Game, data: &std::path::Path) -> Lab {
        let (tx, _rx) = channel();
        let mut cfg = Config { data: data.to_path_buf(), ..Config::default() };
        cfg.log = false;
        cfg.max_players = 16;
        let door = TcpListener::bind("127.0.0.1:0").expect("a port");
        let mut s = Server {
            path: data.join("lab.cav"),
            cfg,
            game,
            addr: door.local_addr().expect("its address"),
            peers: vec![],
            host: None,
            next_peer: 1,
            next_conn: 1,
            stats: Arc::new(Stats::default()),
            saved: Instant::now(),
            changed: false,
            status: Arc::new(Mutex::new(ServerStatus::default())),
            shadow: HashMap::new(),
            tx,
            minute: (Instant::now(), 0),
            keepers: Keepers::open(data.join("lab.keepers"), &[]),
            bench: Some(Bench::default()),
        };
        s.game.world.dirty = Some(HashSet::new());
        Lab { s, door, players: vec![], now: 0, made: vec![] }
    }
    pub fn world(&mut self) -> &mut Game {
        &mut self.s.game
    }
    pub fn seen(&self) -> &Game {
        &self.s.game
    }
    /// The world as player `i` should see it.
    pub fn view<T>(&mut self, i: usize, f: impl FnOnce(&mut Game) -> T) -> T {
        let g = self.s.game.guest_index(self.players[i].id);
        self.s.game.view_as_mut(g, f)
    }
    /// The world itself and a player's copy of it.
    pub fn pair(&self, i: usize) -> (&Game, &Game) {
        (&self.s.game, &self.players[i].game)
    }
    pub fn is_host(&self, i: usize) -> bool {
        self.s.host == Some(self.players[i].id)
    }
    /// Their person on the server.
    pub fn person(&mut self, i: usize) -> &mut Body {
        match self.s.game.guest_index(self.players[i].id) {
            Some(g) => &mut self.s.game.ext.guests[g].player,
            None => &mut self.s.game.player,
        }
    }
    pub fn here(&self, i: usize) -> bool {
        self.players[i].gone.is_none() && self.s.peers.iter().any(|p| p.id == self.players[i].id && p.live())
    }
    /// Regions the server holds for sent to them.
    pub fn regions(&self, i: usize) -> Vec<Rk> {
        self.s
            .peers
            .iter()
            .find(|p| p.id == self.players[i].id)
            .map(|p| p.regions.iter().copied().collect())
            .unwrap_or_default()
    }
    pub fn skipped(&self) -> u64 {
        self.s.stats.skipped.load(Ordering::Relaxed)
    }
    /// What is under way to them and not there yet.
    pub fn waiting(&self, i: usize) -> usize {
        self.players[i].down.iter().map(|d| d.2).sum::<usize>()
            + self.players[i].queued.load(Ordering::Relaxed)
    }
    pub fn save_bytes(&self) -> Vec<u8> {
        save::encode(&self.s.game)
    }

    /// Somebody knocks. With the token of an earlier stay they get their place back.
    pub fn join(&mut self, name: &str, token: u64, lag: u64, width: f64) -> Result<usize, String> {
        let far = TcpStream::connect(self.door.local_addr().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let (near, _) = self.door.accept().map_err(|e| e.to_string())?;
        let reader = BufReader::new(near.try_clone().map_err(|e| e.to_string())?);
        self.s.event(Ev::Hello { name: name.into(), token, more: vec![], stream: near, reader });
        self.s.drop_leavers();
        let Some((conn, out, queued)) = self.s.bench.as_mut().and_then(|b| b.links.pop()) else {
            return Err("turned away".into());
        };
        let id = self
            .s
            .peers
            .iter()
            .find(|p| p.link.as_ref().is_some_and(|l| l.conn == conn))
            .map(|p| p.id)
            .ok_or("no seat")?;
        let p = Player {
            id,
            name: name.into(),
            token: 0,
            remote: Remote::unplugged(id),
            game: Game::new(1),
            joined: false,
            conn,
            out,
            queued,
            down: VecDeque::new(),
            up: VecDeque::new(),
            lag,
            width,
            room: 0.0,
            bytes: 0,
            kinds: BTreeMap::new(),
            seconds: vec![],
            welcome: 0,
            welcome_raw: 0,
            joined_at: 0,
            fx: vec![],
            gone: None,
            _far: far,
        };
        // Somebody who comes back keeps their row.
        if let Some(i) = self.players.iter().position(|q| q.id == id) {
            self.players[i] = p;
            return Ok(i);
        }
        self.players.push(p);
        Ok(self.players.len() - 1)
    }
    /// They all say goodbye, and the server reads it in one go.
    pub fn all_leave(&mut self) {
        for i in 0..self.players.len() {
            self.s.event(Ev::Up(self.players[i].conn, Up::Bye));
            self.players[i].gone = Some("left".into());
        }
        self.s.drop_leavers();
    }
    /// The link breaks without a word.
    pub fn cut(&mut self, i: usize) {
        self.s.event(Ev::Gone(self.players[i].conn, "cut by the test".into()));
        self.players[i].gone = Some("cut".into());
    }
    pub fn leave(&mut self, i: usize) {
        self.s.event(Ev::Up(self.players[i].conn, Up::Bye));
        self.s.drop_leavers();
        self.players[i].gone = Some("left".into());
    }
    /// The held seat of somebody who was cut off runs out.
    pub fn forget(&mut self, i: usize) {
        let id = self.players[i].id;
        if let Some(p) = self.s.peers.iter_mut().find(|p| p.id == id) {
            p.drop = Some("did not come back".into());
        }
        self.s.drop_leavers();
    }

    /// One tick of everything: `inputs` holds the controls and the slot of each player.
    pub fn tick(&mut self, inputs: &[(Input, usize)]) {
        self.now += 1;
        let now = self.now;
        for (p, (input, sel)) in self.players.iter_mut().zip(inputs) {
            if p.gone.is_some() || !p.joined {
                continue;
            }
            p.remote.input(&mut p.game, input, *sel);
            let out = p.remote.outbox.as_mut().map(std::mem::take).unwrap_or_default();
            p.up.extend(out.into_iter().map(|m| (now + p.lag, m)));
        }
        for i in 0..self.players.len() {
            while self.players[i].gone.is_none() && self.players[i].up.front().is_some_and(|m| m.0 <= now) {
                let (conn, m) = (self.players[i].conn, self.players[i].up.pop_front().expect("one").1);
                self.s.event(Ev::Up(conn, m));
            }
        }
        self.s.drop_leavers();
        self.s.tick();
        self.made = self.s.bench.as_mut().map(|b| std::mem::take(&mut b.fx)).unwrap_or_default();
        for p in &mut self.players {
            if p.gone.is_none() {
                p.arrive(now);
            }
        }
    }
}

impl Player {
    fn arrive(&mut self, now: u64) {
        // The writer hands over what the system's buffers take.
        while self.down.iter().map(|d| d.2).sum::<usize>() < SOCKET || self.width <= 0.0 {
            let Ok(f) = self.out.try_recv() else { break };
            self.queued.fetch_sub(f.len(), Ordering::Relaxed);
            let n = f.len();
            self.down.push_back((now, f, n));
        }
        self.room = if self.width > 0.0 { (self.room + self.width).min(self.width * 4.0) } else { f64::MAX };
        while let Some((at, f, left)) = self.down.front_mut() {
            if *at + self.lag > now {
                break;
            }
            if (*left as f64) > self.room {
                *left -= self.room as usize;
                self.room = 0.0;
                break;
            }
            self.room -= *left as f64;
            let f = f.clone();
            self.down.pop_front();
            self.take(&f, now);
        }
    }
    fn take(&mut self, frame: &[u8], now: u64) {
        let size = frame.len() as u64;
        self.bytes += size;
        let raw = net::read_frame(&mut &frame[..], net::MAX_DOWN, true).expect("a whole frame");
        let m: Down = net::decode(&raw).expect("a message");
        let mut note = |k: &str, b: u64| {
            let e = self.kinds.entry(k.into()).or_default();
            (e.0, e.1) = (e.0 + 1, e.1 + b);
        };
        match &m {
            Down::Welcome { .. } => note("Welcome", size),
            Down::Region { .. } => note("Region", size),
            Down::Full(_) => note("Full", size),
            Down::Seats(_) => note("Seats", size),
            Down::Tick(t) => {
                note("Tick", size);
                // What each part of it weighs by itself.
                for (k, v) in [
                    ("  me", net::frame(&t.me)),
                    ("  player", net::frame(&t.player)),
                    ("  vitals", net::frame(&t.vitals)),
                    ("  kin", net::frame(&t.kin)),
                    ("  mobs", net::frame(&t.mobs)),
                    ("  drops", net::frame(&t.drops)),
                    ("  shots", net::frame(&t.shots)),
                    ("  stores", net::frame(&t.stores)),
                    ("  ground", net::frame(&t.ground)),
                    ("  fx", net::frame(&t.fx)),
                    ("  cracks", net::frame(&t.cracks)),
                    ("  trees", net::frame(&t.trees)),
                    ("  line", net::frame(&t.line)),
                    ("  casts", net::frame(&t.casts)),
                ] {
                    let v = v.len() as u64 - 5;
                    if v > 1 {
                        note(k, v);
                    }
                }
            }
            _ => note("other", size),
        }
        let second = ((now - self.joined_at) / 60) as usize;
        if self.joined {
            if self.seconds.len() <= second {
                self.seconds.resize(second + 1, 0);
            }
            self.seconds[second] += size as u32;
        }
        match m {
            Down::Welcome { peer, save, token, .. } => {
                (self.id, self.token, self.joined, self.joined_at) = (peer, token, true, now);
                (self.welcome, self.welcome_raw) = (frame.len(), raw.len());
                self.game = save::decode(&save).expect("the world opens");
                self.remote = Remote::unplugged(peer);
            }
            m if self.joined => {
                self.remote.take(&mut self.game, m);
                if let Some(why) = &self.remote.closed {
                    self.gone = Some(why.clone());
                }
                self.fx.append(&mut self.game.fx);
            }
            _ => {}
        }
    }
}
