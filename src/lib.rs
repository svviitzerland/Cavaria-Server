//! A dedicated Cavaria server: one shared mountain, stepped here at the game's fixed 60 Hz, with
//! any number of players each steering a Kin of their own.
//!
//! Threads: the main loop owns the `Game` and never blocks on the network while anyone plays. An
//! acceptor thread waits for connections, each connection has a reader thread (frames in, checked,
//! decoded and rate limited, into one event queue) and a writer thread (frames out). With nobody
//! connected the main loop blocks on that queue: no ticks, no timers, no wake-ups. See DESIGN.md.
pub mod bot;
pub mod keepers;
#[cfg(test)]
mod lab;
#[cfg(test)]
mod same;

use cavaria::net::wire::{Ground, Sent, ground_diff};
use cavaria::net::{
    self, Down, FULL_EVERY, MAX_UP, More, OLDEST, PADS_MAX, PROTOCOL, PUZZLES, Refusal, SNAP_EVERY,
    ServerStatus, Up,
};
use cavaria::sim::arrive::{Style, guest_color};
use cavaria::sim::body::DT;
use cavaria::sim::game::{Cmd, Fx, Game};
use cavaria::sim::guests::{Seat, Who};
use cavaria::sim::player::Input;
use cavaria::sim::save;
use cavaria::sim::talk::{Ask, SAY_MAX, Voice};
use cavaria::sim::world::{CHUNK, Chunk, Rk, holds, region_of, wants};
use keepers::{Keepers, Known};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Bytes waiting to go out to one player past which they are sent only what cannot be skipped:
/// the moving world is left out (and sent whole once they catch up) rather than piled up.
const BUSY: usize = 48 * 1024;
/// Bytes waiting past which a player is let go: minutes of play that never left.
const STALLED: usize = 32 << 20;
/// A write that makes no progress for this long means the player is gone.
const WRITE_STALL: Duration = Duration::from_secs(30);
/// Most frames a player may send in one second (controls come 30 times a second).
const UP_RATE: u32 = 400;
/// Commands waiting from one player; more are ignored.
const CMD_QUEUE: usize = 64;
/// Controls waiting from one player, at most: half a second.
const INPUT_QUEUE: usize = 30;
/// A seat whose connection has been silent this long may be taken by someone of the same name
/// without its token (their game restarted, say).
const STALE: Duration = Duration::from_secs(3);
/// Changed chunks remembered for sending tile changes; past this the memory is cleared and the
/// next changes go as whole chunks.
const SHADOW_MAX: usize = 8192;

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: SocketAddr,
    /// The save is `<data>/<world>.cav`.
    pub world: String,
    /// Seed for a new world; ignored when the save exists.
    pub seed: u64,
    pub data: PathBuf,
    pub autosave: Duration,
    pub max_players: usize,
    /// Print joins, leaves and saves.
    pub log: bool,
    /// A line shown in players' server lists.
    pub motd: String,
    /// A player who has said nothing for this long is taken to be gone.
    pub timeout: Duration,
    /// How long the seat (Kin and pack) of someone whose link dropped is kept for them to come
    /// back to with their session token.
    pub hold: Duration,
    /// Players who may use every command, beside those in `<data>/<world>.keepers`.
    pub keepers: Vec<String>,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            bind: SocketAddr::from(([0, 0, 0, 0], net::PORT)),
            world: "world".into(),
            seed: 1,
            data: PathBuf::from("data"),
            autosave: Duration::from_mins(2),
            max_players: 8,
            log: true,
            motd: String::new(),
            timeout: net::TIMEOUT,
            hold: Duration::from_mins(1),
            keepers: vec![],
        }
    }
}

/// Numbers anyone may read while the server runs.
#[derive(Default)]
pub struct Stats {
    pub ticks: AtomicU64,
    pub bytes_out: AtomicU64,
    pub bytes_in: AtomicU64,
    /// Players connected right now.
    pub players: AtomicU64,
    /// Seats held for players whose link dropped.
    pub away: AtomicU64,
    pub saves: AtomicU64,
    /// Sending steps left out for players who could not keep up.
    pub skipped: AtomicU64,
    /// Times the main loop woke up (to show that an empty server sleeps).
    pub wakes: AtomicU64,
}

/// Stops a server from anywhere (a signal handler, another thread).
#[derive(Clone)]
pub struct Stopper {
    flag: Arc<AtomicBool>,
    ev: Sender<Ev>,
}
impl Stopper {
    pub fn stop(&self) {
        self.flag.store(true, Ordering::SeqCst);
        let _ = self.ev.send(Ev::Stop);
    }
}

/// Types console lines into a running server.
#[derive(Clone)]
pub struct Console(Sender<Ev>);
impl Console {
    pub fn send(&self, line: &str) {
        let _ = self.0.send(Ev::Console(line.to_string()));
    }
}

/// A running server.
pub struct Handle {
    pub addr: SocketAddr,
    pub stats: Arc<Stats>,
    stopper: Stopper,
    thread: Option<JoinHandle<()>>,
}
impl Handle {
    /// Asks the server to save and stop, and waits for it.
    pub fn stop(mut self) {
        self.stopper.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
    #[must_use]
    pub fn stopper(&self) -> Stopper {
        self.stopper.clone()
    }
    /// A console line, as typed by whoever runs the server: any command of the game, and `keeper`,
    /// `say`, `save` and `stop`.
    pub fn console(&self, line: &str) {
        self.console_sender().send(line);
    }
    #[must_use]
    pub fn console_sender(&self) -> Console {
        Console(self.stopper.ev.clone())
    }
    /// True once the server has stopped.
    #[must_use]
    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
    /// Waits until the server stops (the `stop` console command, or a `Stopper`).
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub enum Ev {
    Hello { name: String, token: u64, more: More, stream: TcpStream, reader: BufReader<TcpStream> },
    Up(u32, Up),
    Gone(u32, String),
    Console(String),
    Stop,
}

/// One TCP connection to a player.
struct Link {
    /// Numbers connections, so news from a replaced one is not taken for the new one.
    conn: u32,
    out: Sender<Arc<Vec<u8>>>,
    /// Bytes queued for the writer and not yet written.
    queued: Arc<AtomicUsize>,
    stream: TcpStream,
}
impl Link {
    fn send_frame(&self, f: Arc<Vec<u8>>, stats: &Stats) -> bool {
        let n = f.len();
        self.queued.fetch_add(n, Ordering::Relaxed);
        stats.bytes_out.fetch_add(n as u64, Ordering::Relaxed);
        self.out.send(f).is_ok()
    }
    fn send(&self, m: &Down, stats: &Stats) -> bool {
        self.send_frame(Arc::new(net::frame(m)), stats)
    }
    fn busy(&self) -> bool {
        self.queued.load(Ordering::Relaxed) > BUSY
    }
    fn close(&self, why: &str, stats: &Stats) {
        self.send(&Down::Bye(why.into()), stats);
        let s = self.stream.try_clone();
        // Let the writer deliver the goodbye first.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            if let Ok(s) = s {
                let _ = s.shutdown(Shutdown::Both);
            }
        });
    }
}

/// Someone playing: their Kin, their pack, and the link to them if they have one right now.
struct Peer {
    id: u32,
    name: String,
    token: u64,
    link: Option<Link>,
    /// Since when the link has been down; the seat is let go after `Config::hold`.
    away: Option<Instant>,
    heard: Instant,
    /// Controls waiting, by number, oldest first.
    inputs: VecDeque<(u32, Input)>,
    /// What is held down now; presses are spent once a tick has used them.
    held: Input,
    /// The last control number used.
    ack: u32,
    /// Ticks in a row the queue of controls has been longer than needed.
    long: u32,
    sel: u8,
    cmds: VecDeque<Cmd>,
    /// Regions this player has been sent.
    regions: HashSet<Rk>,
    /// What this player was last sent.
    sent: Sent,
    /// Chunks they missed while busy, sent whole once they catch up.
    owed: HashSet<(i32, i32)>,
    /// Effects gathered for the next sending step.
    fx: Vec<Fx>,
    /// When they were last sent anything at all.
    last_sent: Instant,
    seats: Vec<Seat>,
    /// May use every command.
    keeper: bool,
    /// Let go of the seat after this tick.
    drop: Option<String>,
}
impl Peer {
    fn new(id: u32, name: String, token: u64) -> Self {
        Peer {
            id,
            name,
            token,
            link: None,
            away: None,
            heard: Instant::now(),
            inputs: VecDeque::new(),
            held: Input::default(),
            ack: 0,
            long: 0,
            sel: 0,
            cmds: VecDeque::new(),
            regions: HashSet::new(),
            sent: Sent::default(),
            owed: HashSet::new(),
            fx: vec![],
            last_sent: Instant::now(),
            seats: vec![],
            keeper: false,
            drop: None,
        }
    }
    fn send(&mut self, m: &Down, stats: &Stats) {
        if let Some(l) = &self.link {
            l.send(m, stats);
            self.last_sent = Instant::now();
        }
    }
    fn live(&self) -> bool {
        self.link.is_some()
    }
}

/// Loads the world (or makes it), binds, and starts the server thread.
///
/// # Errors
/// When the data folder or save cannot be read or written, or the address cannot be bound.
pub fn start(cfg: Config) -> io::Result<Handle> {
    std::fs::create_dir_all(&cfg.data)?;
    let path = cfg.data.join(format!("{}.cav", cfg.world));
    let game = if path.exists() {
        let g = save::load(&path).map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
        say(&cfg, &format!("loaded {} (day {}, {} Kin)", g.world.name, g.day, g.kin.len()));
        g
    } else {
        let g = Game::new(cfg.seed);
        save::write_atomic(&path, &save::encode(&g))?;
        say(&cfg, &format!("made a new world, {}, from seed {}", g.world.name, cfg.seed));
        g
    };
    let keepers = Keepers::open(cfg.data.join(format!("{}.keepers", cfg.world)), &cfg.keepers);
    if !cfg.keepers.is_empty() {
        keepers.save()?;
    }
    let listener = TcpListener::bind(cfg.bind)?;
    let addr = listener.local_addr()?;
    say(&cfg, &format!("listening on {addr}"));
    let flag = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Stats::default());
    let (tx, rx) = channel();
    let mut s = Server {
        cfg,
        path,
        game,
        addr,
        peers: vec![],
        host: None,
        next_peer: 1,
        next_conn: 1,
        stats: stats.clone(),
        saved: Instant::now(),
        changed: false,
        status: Arc::new(Mutex::new(ServerStatus::default())),
        shadow: HashMap::new(),
        tx: tx.clone(),
        minute: (Instant::now(), 0),
        keepers,
        #[cfg(test)]
        bench: None,
    };
    // Before the door opens, or the first to ask gets an empty answer.
    s.update_status();
    accept_loop(listener, tx.clone(), flag.clone(), s.status.clone(), s.cfg.clone());
    let stop = flag.clone();
    let thread =
        std::thread::Builder::new().name("cavaria-server".into()).spawn(move || s.run(&stop, &rx))?;
    Ok(Handle { addr, stats, stopper: Stopper { flag, ev: tx }, thread: Some(thread) })
}

fn say(cfg: &Config, msg: &str) {
    if cfg.log {
        let secs =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let (h, m, s) = (secs / 3600 % 24, secs / 60 % 60, secs % 60);
        println!("[{h:02}:{m:02}:{s:02} UTC] {msg}");
    }
}

/// Waits for connections on a thread of its own; each gets a short-lived thread that reads its
/// greeting.
fn accept_loop(
    listener: TcpListener,
    tx: Sender<Ev>,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<ServerStatus>>,
    cfg: Config,
) {
    std::thread::spawn(move || {
        for c in listener.incoming() {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = c else { continue };
            let from = stream.peer_addr().map_or_else(|_| "someone".into(), |a| a.to_string());
            let (tx, status, cfg) = (tx.clone(), status.clone(), cfg.clone());
            std::thread::spawn(move || {
                if let Err(e) = greet(stream, &tx, &status) {
                    say(&cfg, &format!("{from} turned away: {e}"));
                }
            });
        }
    });
}

/// A session token: unguessable enough for a game without accounts.
fn new_token() -> u64 {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()),
    );
    h.finish().max(1)
}

struct Server {
    cfg: Config,
    path: PathBuf,
    game: Game,
    addr: SocketAddr,
    peers: Vec<Peer>,
    /// The peer steering `game.player`, the first Lantern. Everyone else is a guest.
    host: Option<u32>,
    next_peer: u32,
    next_conn: u32,
    stats: Arc<Stats>,
    saved: Instant,
    /// Whether anything happened since the last save.
    changed: bool,
    /// What the server tells those who only ask, kept current for the greeting threads.
    status: Arc<Mutex<ServerStatus>>,
    /// Chunks as last sent to everyone, so changes go as changed tiles.
    shadow: HashMap<(i32, i32), Chunk>,
    tx: Sender<Ev>,
    /// For the once-a-minute report: when it started and the CPU-free tick count.
    minute: (Instant, u64),
    keepers: Keepers,
    /// Links without threads or a clock, for tests (lab.rs).
    #[cfg(test)]
    bench: Option<lab::Bench>,
}

impl Server {
    fn run(&mut self, stop: &AtomicBool, rx: &Receiver<Ev>) {
        self.game.world.dirty = Some(HashSet::new());
        let mut next = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            if !self.peers.iter().any(Peer::live) {
                // Nobody here: the world waits for them, as it does behind a pause menu, and the
                // server sleeps until someone knocks (or a held seat runs out).
                if self.changed {
                    self.save();
                }
                self.stats.wakes.fetch_add(1, Ordering::Relaxed);
                let ev = match self.next_expiry() {
                    Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Ok(ev) => Some(ev),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    },
                    None => match rx.recv() {
                        Ok(ev) => Some(ev),
                        Err(_) => break,
                    },
                };
                if let Some(ev) = ev
                    && self.event(ev)
                {
                    break;
                }
                if self.events(rx) {
                    break;
                }
                self.expire();
                next = Instant::now();
                continue;
            }
            if self.events(rx) {
                break;
            }
            self.expire();
            if self.changed && self.saved.elapsed() >= self.cfg.autosave {
                self.save();
            }
            if !self.peers.iter().any(Peer::live) {
                continue;
            }
            self.tick();
            self.stats.ticks.fetch_add(1, Ordering::Relaxed);
            self.report();
            next += Duration::from_secs_f32(DT);
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else if now - next > Duration::from_millis(250) {
                // Far behind (a slow save, a stall): skip ahead instead of racing to catch up.
                next = now;
            }
        }
        for p in &mut self.peers {
            if let Some(l) = &p.link {
                l.close("The server is stopping.", &self.stats);
            }
        }
        self.save();
        // Give the writers a moment to deliver the goodbye.
        std::thread::sleep(Duration::from_millis(250));
        // Wake the acceptor so it sees the stop.
        let _ = TcpStream::connect_timeout(&self.local_addr(), Duration::from_millis(200));
        say(&self.cfg, "stopped");
    }

    fn local_addr(&self) -> SocketAddr {
        let mut a = self.addr;
        if a.ip().is_unspecified() {
            a.set_ip([127, 0, 0, 1].into());
        }
        a
    }

    /// Once a minute of play: who is here and what sharing the world costs.
    #[allow(clippy::cast_precision_loss)] // byte counts shown in KB/s; rounding is fine
    fn report(&mut self) {
        let secs = self.minute.0.elapsed().as_secs_f64();
        if secs < 60.0 {
            return;
        }
        let out = self.stats.bytes_out.swap(0, Ordering::Relaxed) as f64;
        let inn = self.stats.bytes_in.swap(0, Ordering::Relaxed) as f64;
        let ticks = self.stats.ticks.load(Ordering::Relaxed);
        let rate = (ticks - self.minute.1) as f64 / secs;
        self.minute = (Instant::now(), ticks);
        let n = self.peers.iter().filter(|p| p.live()).count();
        let per = out / secs / 1e3 / n.max(1) as f64;
        say(
            &self.cfg,
            &format!(
                "day {}, {n} playing; last minute {:.1} KB/s out ({per:.1} per player), {:.1} KB/s in, {rate:.0} ticks/s",
                self.game.day,
                out / secs / 1e3,
                inn / secs / 1e3
            ),
        );
    }

    fn update_status(&self) {
        let mut s = self.status.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *s = ServerStatus {
            name: self.game.world.name.clone(),
            motd: self.cfg.motd.clone(),
            players: u32::try_from(self.peers.len()).unwrap_or(u32::MAX),
            max: u32::try_from(self.cfg.max_players).unwrap_or(u32::MAX),
            version: net::VERSION.into(),
            protocol: PROTOCOL,
        };
        self.stats.players.store(self.peers.iter().filter(|p| p.live()).count() as u64, Ordering::Relaxed);
        self.stats.away.store(self.peers.iter().filter(|p| !p.live()).count() as u64, Ordering::Relaxed);
    }

    /// A line typed here. The game reads it and does it, as for a keeper who plays. True when the
    /// server should stop.
    fn console(&mut self, l: &str) -> bool {
        match self.game.console(l) {
            Ok(s) if s.is_empty() => {}
            Ok(s) => {
                self.changed = true;
                say(&self.cfg, &s);
            }
            Err(s) => say(&self.cfg, &s),
        }
        self.asked()
    }
    /// Does what a line left for the server to do. True when it should stop.
    fn asked(&mut self) -> bool {
        let mut stop = false;
        for a in std::mem::take(&mut self.game.ext.talk.asks) {
            match a {
                Ask::Save => self.save(),
                Ask::Stop => stop = true,
                Ask::Note(line) => say(&self.cfg, &line),
                Ask::Keeper { name, on } => self.name_keeper(&name, on),
                Ask::Kick(peer) => {
                    let id = peer.or(self.host);
                    if let Some(p) = self.peers.iter_mut().find(|p| Some(p.id) == id) {
                        if let Some(l) = p.link.take() {
                            l.close("You were sent away.", &self.stats);
                        }
                        p.drop = Some("sent away".into());
                    }
                }
            }
        }
        stop
    }
    /// The owner lets somebody use every command, or takes it back.
    fn name_keeper(&mut self, name: &str, on: bool) {
        let Some(name) = net::check_name(name) else {
            return say(&self.cfg, &format!("Nobody can be called {}.", net::printable(name)));
        };
        let p = self.peers.iter_mut().find(|p| p.name.to_lowercase() == name.to_lowercase());
        let token = p.as_ref().map_or(0, |p| p.token);
        let changed = self.keepers.set(&name, token, on);
        if let Some(p) = p {
            p.keeper = on;
        }
        self.keep_keepers();
        self.seats_changed();
        let what = match (on, changed) {
            (true, _) if token == 0 => "is a keeper from the next time they join",
            (true, _) => "is a keeper now",
            (false, true) => "is no longer a keeper",
            (false, false) => "was no keeper",
        };
        say(&self.cfg, &format!("{name} {what}"));
    }
    fn keep_keepers(&self) {
        if let Err(e) = self.keepers.save() {
            say(&self.cfg, &format!("could not write down the keepers: {e}"));
        }
    }

    fn save(&mut self) {
        self.saved = Instant::now();
        self.changed = false;
        match save::write_atomic(&self.path, &save::encode(&self.game)) {
            Ok(()) => {
                self.stats.saves.fetch_add(1, Ordering::Relaxed);
                say(&self.cfg, &format!("saved {} (day {})", self.path.display(), self.game.day));
            }
            Err(e) => say(&self.cfg, &format!("could not save: {e}")),
        }
    }

    /// Everything that has arrived. True when the server should stop.
    fn events(&mut self, rx: &Receiver<Ev>) -> bool {
        while let Ok(ev) = rx.try_recv() {
            if self.event(ev) {
                return true;
            }
        }
        self.drop_leavers();
        false
    }

    fn event(&mut self, ev: Ev) -> bool {
        match ev {
            Ev::Hello { name, token, more, stream, reader } => self.join(name, token, &more, stream, reader),
            Ev::Up(conn, m) => {
                let Some(p) = self.peers.iter_mut().find(|p| p.link.as_ref().is_some_and(|l| l.conn == conn))
                else {
                    return false;
                };
                p.heard = Instant::now();
                match m {
                    Up::Input { seq, sel, pads } => {
                        p.sel = sel;
                        for (k, pad) in pads.iter().enumerate() {
                            let n = seq.wrapping_add(u32::try_from(k).unwrap_or(0));
                            let fresh = p.inputs.back().map_or(p.ack, |b| b.0);
                            if n.wrapping_sub(fresh).cast_signed() > 0 {
                                p.inputs.push_back((n, sanitize(pad.input())));
                            }
                        }
                        while p.inputs.len() > INPUT_QUEUE {
                            merge_oldest(&mut p.inputs);
                        }
                    }
                    Up::Cmd(c) => {
                        if p.cmds.len() < CMD_QUEUE {
                            p.cmds.push_back(c);
                        }
                    }
                    Up::Bye => p.drop = Some("left".into()),
                    Up::Ping(_) => {}
                    Up::Hello { .. } | Up::Status { .. } => p.drop = Some("greeted twice".into()),
                }
            }
            Ev::Gone(conn, why) => {
                if let Some(p) =
                    self.peers.iter_mut().find(|p| p.link.as_ref().is_some_and(|l| l.conn == conn))
                {
                    let l = p.link.take();
                    if let Some(l) = l {
                        let _ = l.stream.shutdown(Shutdown::Both);
                    }
                    p.away = Some(Instant::now());
                    p.inputs.clear();
                    p.held = Input::default();
                    say(&self.cfg, &format!("{} lost their link ({why}); keeping their place", p.name));
                    self.seats_changed();
                    self.update_status();
                }
            }
            Ev::Console(l) => return self.console(&l),
            Ev::Stop => return true,
        }
        false
    }

    /// When the first held seat runs out, if any.
    fn next_expiry(&self) -> Option<Instant> {
        self.peers.iter().filter_map(|p| p.away).min().map(|a| a + self.cfg.hold)
    }
    /// Seats held too long are let go.
    fn expire(&mut self) {
        let hold = self.cfg.hold;
        for p in &mut self.peers {
            if p.away.is_some_and(|a| a.elapsed() >= hold) {
                p.drop.get_or_insert_with(|| "did not come back".into());
            }
        }
        self.drop_leavers();
    }

    #[allow(clippy::needless_pass_by_value)] // the stream and reader move into threads, or are dropped to hang up
    fn join(
        &mut self,
        name: String,
        token: u64,
        more: &More,
        stream: TcpStream,
        reader: BufReader<TcpStream>,
    ) {
        let lower = name.to_lowercase();
        let mine = self.peers.iter().position(|p| p.name.to_lowercase() == lower);
        // Someone of this name already has a seat: theirs again if they bring its token, or if
        // that seat has gone quiet; otherwise the name is taken.
        let resume = mine.filter(|i| token != 0 && self.peers[*i].token == token);
        if let Some(i) = mine
            && resume.is_none()
        {
            let p = &self.peers[i];
            if p.live() && p.heard.elapsed() < STALE {
                refuse(&self.cfg, &name, &stream, Refusal::NameTaken);
                return;
            }
            self.peers[i].drop = Some("replaced by a new session".into());
            self.drop_leavers();
        }
        if resume.is_none() && self.peers.len() >= self.cfg.max_players {
            refuse(&self.cfg, &name, &stream, Refusal::Full);
            return;
        }
        let i = if let Some(i) = resume {
            let p = &mut self.peers[i];
            if let Some(old) = p.link.take() {
                old.close("You joined again from elsewhere.", &self.stats);
            }
            say(&self.cfg, &format!("{name} came back"));
            i
        } else {
            let id = self.next_peer;
            self.next_peer += 1;
            if self.host.is_none() {
                self.host = Some(id);
            } else {
                self.game.add_guest(id);
            }
            let fresh = new_token();
            let known = self.keepers.greet(&name, token, fresh);
            let mut p = Peer::new(id, name.clone(), if let Known::Keeper(t) = known { t } else { fresh });
            p.keeper = matches!(known, Known::Keeper(_));
            self.peers.push(p);
            match known {
                // Written only when it changed: the owner may be editing it.
                Known::Keeper(t) if t == fresh => self.keep_keepers(),
                Known::Stranger => say(
                    &self.cfg,
                    &format!(
                        "{name} has the name of a keeper but not their token. Type keeper {name} if it is them"
                    ),
                ),
                _ => {}
            }
            self.peers.len() - 1
        };
        let Ok(link) = self.connect(stream, reader) else { return };
        let p = &mut self.peers[i];
        // A fresh start for the new connection: everything is sent again from nothing.
        (p.away, p.heard, p.ack, p.drop) = (None, Instant::now(), 0, None);
        p.inputs.clear();
        p.held = Input::default();
        p.sent = Sent::default();
        p.regions.clear();
        p.owed.clear();
        p.fx.clear();
        p.seats.clear();
        p.link = Some(link);
        let (id, token) = (p.id, p.token);
        let guest = self.game.guest_index(id);
        // The save has all the ground. Only what is around them is kept up to date from here on;
        // the rest is sent again when they come near.
        let at = self.spot(id);
        let hot = self.game.world.hot_regions();
        self.peers[i].regions = hot.into_iter().filter(|k| wants(*k, at)).collect();
        let save = self.game.view_as(guest, save::encode);
        let resumed = resume.is_some();
        // Counted before they hear that they are in.
        self.update_status();
        self.peers[i].send(&welcome(id, save, token, resumed, more), &self.stats);
        if !resumed {
            let who = match guest {
                Some(g) => self.game.ext.guests[g].player.name.clone(),
                None => self.game.player.name.clone(),
            };
            let n = self.peers.iter().filter(|p| p.live()).count();
            say(&self.cfg, &format!("{name} joined as {who} (#{id}); {n} playing"));
        }
        // Everyone sees them drop in, under the name they play as. Coming back is a small hop.
        let me = match guest {
            Some(g) => self.game.ext.guests[g].me.as_ref(),
            None => self.game.ext.me.as_ref(),
        };
        if let Some(kin) = me.map(|m| m.id) {
            let style = if resumed { Style::Hop } else { Style::Guest };
            if self.game.arrive(kin, style)
                && let Some(Fx::Arrive { tag, .. }) = self.game.fx.last_mut()
                && style == Style::Guest
            {
                tag.clone_from(&name);
            }
        }
        self.changed = true;
        self.seats_changed();
    }

    /// Starts the reader and writer threads of a player's connection.
    fn connect(&mut self, stream: TcpStream, reader: BufReader<TcpStream>) -> io::Result<Link> {
        let conn = self.next_conn;
        self.next_conn += 1;
        #[cfg(test)]
        if let Some(b) = &mut self.bench {
            let ((out, queue), queued) = (channel(), Arc::new(AtomicUsize::new(0)));
            b.links.push((conn, queue, queued.clone()));
            return Ok(Link { conn, out, queued, stream });
        }
        stream.set_write_timeout(Some(WRITE_STALL))?;
        stream.set_read_timeout(Some(self.cfg.timeout))?;
        let (out, queue) = channel::<Arc<Vec<u8>>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let ws = stream.try_clone()?;
        let (gone, left) = (self.tx.clone(), queued.clone());
        std::thread::spawn(move || {
            let mut w = BufWriter::with_capacity(64 * 1024, ws);
            while let Ok(f) = queue.recv() {
                // Everything waiting goes out in one write.
                let mut n = f.len();
                let mut ok = w.write_all(&f).is_ok();
                for more in queue.try_iter() {
                    n += more.len();
                    ok = ok && w.write_all(&more).is_ok();
                }
                ok = ok && w.flush().is_ok();
                left.fetch_sub(n, Ordering::Relaxed);
                if !ok {
                    break;
                }
            }
            let _ = gone.send(Ev::Gone(conn, "connection lost".into()));
        });
        let up = self.tx.clone();
        let stats = self.stats.clone();
        let link = Link { conn, out: out.clone(), queued: queued.clone(), stream };
        std::thread::spawn(move || read_loop(conn, reader, &up, &stats, &out, &queued));
        Ok(link)
    }

    fn drop_leavers(&mut self) {
        let mut any = false;
        // The host goes last, so the first Lantern never passes to somebody who is leaving too.
        let host = self.host;
        let next = |peers: &[Peer]| {
            let goes = |p: &Peer| p.drop.is_some();
            let guest = peers.iter().position(|p| goes(p) && Some(p.id) != host);
            guest.or_else(|| peers.iter().position(goes))
        };
        while let Some(i) = next(&self.peers) {
            any = true;
            let p = self.peers.remove(i);
            if let Some(l) = &p.link {
                let _ = l.stream.shutdown(Shutdown::Both);
            }
            if self.host == Some(p.id) {
                // The first Lantern passes to someone still here, if anyone is. Someone whose link is
                // down gets it only when nobody else plays.
                self.host = None;
                let live = |id: u32| self.peers.iter().any(|p| p.id == id && p.live());
                let guests = &self.game.ext.guests;
                let to = guests.iter().position(|g| live(g.peer)).unwrap_or(0);
                if let Some(next) = guests.get(to).map(|g| g.peer) {
                    self.game.promote_guest(to);
                    self.game.drop_guest(to);
                    self.host = Some(next);
                    // The new host chooses perks now: everyone is told.
                    self.seats_changed();
                }
            } else if let Some(g) = self.game.guest_index(p.id) {
                self.game.drop_guest(g);
            }
            let why = p.drop.unwrap_or_default();
            let n = self.peers.iter().filter(|p| p.live()).count();
            say(&self.cfg, &format!("{} left ({why}); {n} playing", p.name));
        }
        if any {
            self.changed = true;
            self.seats_changed();
            self.update_status();
        }
    }

    /// Who plays or steers which Kin changed: the game knows it at once, for talk and commands, and
    /// everyone is told at the next sending step.
    fn seats_changed(&mut self) {
        for p in &mut self.peers {
            p.seats.clear();
        }
        let host = self.host;
        let voice =
            |p: &Peer| Voice::new(Some(p.id).filter(|id| Some(*id) != host), &p.name, p.keeper, !p.live());
        self.game.seat_voices(self.peers.iter().map(voice));
    }
    fn seats(&self) -> Vec<Seat> {
        self.peers
            .iter()
            .filter_map(|p| {
                let kin = match self.game.guest_index(p.id) {
                    Some(i) => self.game.ext.guests[i].me.as_ref()?.id,
                    None if self.host == Some(p.id) => self.game.ext.me.as_ref()?.id,
                    None => return None,
                };
                let host = self.host == Some(p.id);
                let (name, color, keeper) = (p.name.clone(), guest_color(kin), p.keeper);
                Some(Seat { kin, name, color, host, keeper })
            })
            .collect()
    }

    fn tick(&mut self) {
        self.changed = true;
        let g = &mut self.game;
        // Whose each effect is: the host's, a guest's, or the world's (no entry).
        let mut owner: Vec<(std::ops::Range<usize>, Who)> = vec![];
        let host = self.host;
        // Passing a Lantern changes who steers whom, which everyone is told.
        let mut led = false;
        // Interface commands first, each checked and applied to its sender's own person.
        for p in &mut self.peers {
            while let Some(c) = p.cmds.pop_front() {
                led |= matches!(c, Cmd::Take(_));
                if Some(p.id) == host {
                    let from = g.fx.len();
                    if g.allowed(&c) {
                        g.command(c);
                    }
                    owner.push((from..g.fx.len(), Who::Host));
                } else if let Some(i) = g.guest_index(p.id) {
                    owner.push((g.guest_command(i, c), Who::Guest(p.id)));
                }
            }
        }
        // What a command did to somebody else, and what it left for the server to do.
        owner.append(&mut g.ext.owned);
        if led {
            self.seats_changed();
        }
        self.asked();
        let g = &mut self.game;
        let slots = g.player.bag.0.len();
        let mut host_input = Input::default();
        let mut guest_inputs = vec![Input::default(); g.ext.guests.len()];
        for p in &mut self.peers {
            // One tick of controls a tick. A queue that stays long (after a hiccup, or a player
            // whose clock runs a little fast) is shortened gently: two ticks become one, so the
            // player catches up without losing a press. Short bursts are left alone, since every
            // merge costs the player a small correction.
            p.long = if p.inputs.len() > 2 { p.long + 1 } else { 0 };
            if p.inputs.len() > 5 || p.long > 30 {
                merge_oldest(&mut p.inputs);
                p.long = 0;
            }
            if let Some((n, i)) = p.inputs.pop_front() {
                p.held = latch(&p.held, &i);
                p.ack = n;
            }
            let sel = (p.sel as usize).min(slots - 1);
            if Some(p.id) == host {
                host_input = p.held.clone();
                g.player.sel = sel;
            } else if let Some(i) = g.guest_index(p.id) {
                guest_inputs[i] = p.held.clone();
                g.ext.guests[i].player.sel = sel;
            }
            spend(&mut p.held);
        }
        owner.extend(g.step_with(&host_input, &guest_inputs));
        let fx: Vec<Fx> = g.fx.drain(..).collect();
        self.gather_fx(&fx, &owner);
        #[cfg(test)]
        if let Some(b) = &mut self.bench {
            b.fx = fx;
        }
        let t = self.game.tick;
        if t.is_multiple_of(SNAP_EVERY) {
            self.send_step(t.is_multiple_of(FULL_EVERY));
        }
        self.drop_leavers();
    }

    /// Each effect goes to those who should see or hear it, at the next sending step.
    /// The rules are the game's (`net::heard_by`), so a guest gets what a player alone would.
    fn gather_fx(&mut self, fx: &[Fx], owner: &[(std::ops::Range<usize>, Who)]) {
        if fx.is_empty() {
            return;
        }
        let g = &self.game;
        for p in &mut self.peers {
            if !p.live() {
                continue;
            }
            let (me, at) = match g.guest_index(p.id) {
                Some(i) => (Who::Guest(p.id), g.ext.guests[i].player.body.center()),
                None if self.host == Some(p.id) => (Who::Host, g.player.body.center()),
                None => continue,
            };
            for (i, f) in fx.iter().enumerate() {
                p.fx.extend(net::heard_by(f, net::whose(owner, i), me, at));
            }
        }
    }

    /// One sending step (20 a second): new regions, changed ground, and what moved, to each
    /// player in one frame. Players who are behind are skipped and catch up later.
    fn send_step(&mut self, full: bool) {
        let ground = self.changed_ground();
        let seats = self.seats();
        for i in 0..self.peers.len() {
            let Some(link) = &self.peers[i].link else { continue };
            if link.queued.load(Ordering::Relaxed) > STALLED {
                self.peers[i].drop = Some("too far behind for too long".into());
                continue;
            }
            let busy = link.busy();
            let p = &mut self.peers[i];
            let theirs = |c: &(i32, i32)| {
                // A chunk can lie across two regions side by side. Bands are whole chunks high.
                let (x, y) = (c.0 * CHUNK, c.1 * CHUNK);
                p.regions.contains(&region_of(x, y)) || p.regions.contains(&region_of(x + CHUNK - 1, y))
            };
            let changed: Vec<(i32, i32)> = ground.keys().filter(|c| theirs(c)).copied().collect();
            if busy {
                // What they miss now is sent whole once they catch up. Effects are of the moment;
                // a player this far behind would only see them late. Arrivals are kept: a player
                // who just joined is busy taking the world in, and must still see their own landing.
                // Words are kept too: they are worth as much a moment later.
                p.owed.extend(changed);
                p.fx.retain(|f| matches!(f, Fx::Arrive { .. } | Fx::Said { .. } | Fx::Answer { .. }));
                self.stats.skipped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            self.send_regions(i);
            let guest = self.game.guest_index(self.peers[i].id);
            let p = &mut self.peers[i];
            let mut sent = std::mem::take(&mut p.sent);
            let ack = p.ack;
            let (mut tick, patch) =
                self.game.view_as_mut(guest, |g| (sent.tick(g, ack), if full { sent.full(g) } else { None }));
            let p = &mut self.peers[i];
            p.sent = sent;
            // Ground: tile changes where they had the chunk as everyone did, whole chunks where
            // they missed some.
            for cell in changed {
                if p.owed.contains(&cell) {
                    continue;
                }
                if let Some(Some(g)) = ground.get(&cell) {
                    tick.ground.push(g.clone());
                }
            }
            for cell in std::mem::take(&mut p.owed) {
                if let Some(c) = self.game.world.chunk(cell.0, cell.1) {
                    tick.ground.push(Ground::Whole(c));
                }
            }
            tick.fx = std::mem::take(&mut p.fx);
            let quiet = tick.is_empty() && p.last_sent.elapsed() < Duration::from_millis(500);
            if !quiet {
                p.send(&Down::Tick(Box::new(tick)), &self.stats);
            }
            if let Some(patch) = patch {
                p.send(&Down::Full(patch), &self.stats);
            }
            // Seats change on joining and leaving, and also when someone falls and the Lantern
            // passes to another Kin inside the world's step: compare, rather than be told.
            // Their own is among them: it says whether they are the host, and a keeper.
            if p.seats != seats && !seats.is_empty() {
                p.send(&Down::Seats(seats.clone()), &self.stats);
                p.seats.clone_from(&seats);
            }
        }
    }

    /// Ground changed since the last sending step: for each chunk, its tile changes against what
    /// everyone was sent before (`None` if in the end nothing differs).
    fn changed_ground(&mut self) -> HashMap<(i32, i32), Option<Ground>> {
        let Some(dirty) = self.game.world.dirty.as_mut() else { return HashMap::new() };
        let cells: Vec<(i32, i32)> = dirty.drain().collect();
        if self.shadow.len() > SHADOW_MAX {
            self.shadow.clear();
        }
        if self.game.tick.is_multiple_of(FULL_EVERY) {
            let w = &self.game.world;
            self.shadow.retain(|(cx, cy), _| w.is_hot_at(cx * CHUNK, cy * CHUNK));
        }
        let mut out = HashMap::new();
        for cell in cells {
            let Some(c) = self.game.world.chunk(cell.0, cell.1) else { continue };
            let d = ground_diff(self.shadow.get(&cell), &c);
            self.shadow.insert(cell, c);
            out.insert(cell, d);
        }
        out
    }

    /// Where a player is, in tiles.
    fn spot(&self, id: u32) -> (i32, i32) {
        let p = self.game.guest_index(id).map_or(&self.game.player, |g| &self.game.ext.guests[g].player);
        p.body.tile()
    }
    /// Ground near a player that they have not been sent yet, or not since they were last here.
    fn send_regions(&mut self, i: usize) {
        let at = self.spot(self.peers[i].id);
        self.peers[i].regions.retain(|k| holds(*k, at));
        for k in self.game.world.hot_regions() {
            if self.peers[i].regions.contains(&k) || !wants(k, at) {
                continue;
            }
            if let Some(bytes) = self.game.world.region_bytes(k) {
                let p = &mut self.peers[i];
                p.regions.insert(k);
                // The region carries its chunks as they are now.
                p.owed.retain(|c| region_of(c.0 * CHUNK, c.1 * CHUNK) != k);
                p.send(&Down::Region { k, bytes }, &self.stats);
            }
        }
    }
}

/// The word that somebody is in, with our tables when theirs are others.
fn welcome(peer: u32, save: Vec<u8>, token: u64, resumed: bool, theirs: &More) -> Down {
    let version = net::VERSION.into();
    Down::Welcome { peer, save, token, resumed, protocol: PROTOCOL, version, more: net::tables_for(theirs) }
}

fn refuse(cfg: &Config, name: &str, stream: &TcpStream, r: Refusal) {
    say(cfg, &format!("{name} turned away: {r}"));
    let mut w = BufWriter::new(stream);
    let _ = net::write_msg(&mut w, &Down::Refused(r)).and_then(|()| w.flush());
}

/// Reads the greeting, checks the protocol and name, and hands the connection to the main loop.
/// Someone who only asks how the server is doing is answered and let go here.
fn greet(stream: TcpStream, tx: &Sender<Ev>, status: &Mutex<ServerStatus>) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let first = net::read_frame(&mut reader, MAX_UP, false)?;
    let answer = |m: &Down| {
        let mut w = BufWriter::new(&stream);
        let _ = net::write_msg(&mut w, m).and_then(|()| w.flush());
    };
    let refuse = |r: Refusal| {
        answer(&Down::Refused(r.clone()));
        Err(io::Error::new(io::ErrorKind::InvalidData, r.to_string()))
    };
    // The protocol first, read the way every version writes it, so any player is told why. A later
    // game than this server may still speak ours: it hears our version and decides (net/remote.rs).
    if let Some(theirs) = net::hello_protocol(&first)
        && theirs < OLDEST
    {
        let _ = refuse(Refusal::Version { server: net::VERSION.into(), protocol: PROTOCOL });
        return Err(io::Error::other(format!("protocol {theirs}, older than {OLDEST}")));
    }
    let (name, token, more) = match net::decode::<Up>(&first) {
        Ok(Up::Hello { name, token, more, .. }) => (name, token, more),
        Ok(Up::Status { .. }) => {
            let s = status.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            return (&stream).write_all(&net::status_frame(&s));
        }
        // A greeting of a later version that has changed its shape: they hear which version we are.
        Err(_) if net::hello_protocol(&first).is_some_and(|p| p != PROTOCOL) => {
            return refuse(Refusal::Version { server: net::VERSION.into(), protocol: PROTOCOL });
        }
        _ => return refuse(Refusal::Other("say hello first".into())),
    };
    let Some(name) = net::check_name(&name) else { return refuse(Refusal::BadName) };
    tx.send(Ev::Hello { name, token, more, stream, reader }).map_err(|_| io::Error::other("server stopping"))
}

fn read_loop(
    conn: u32,
    mut reader: BufReader<TcpStream>,
    tx: &Sender<Ev>,
    stats: &Stats,
    out: &Sender<Arc<Vec<u8>>>,
    queued: &AtomicUsize,
) {
    let mut window = Instant::now();
    let mut count = 0;
    let mut puzzles = 0;
    let why = loop {
        let frame = match net::read_frame(&mut reader, MAX_UP, false) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break "connection closed".to_string(),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                break "no heartbeat".to_string();
            }
            Err(e) => break e.to_string(),
        };
        stats.bytes_in.fetch_add(frame.len() as u64 + 5, Ordering::Relaxed);
        count += 1;
        if window.elapsed() >= Duration::from_secs(1) {
            window = Instant::now();
            count = 0;
        } else if count > UP_RATE {
            break "sending too fast".into();
        }
        let got = net::decode::<Up>(&frame);
        // A later game may ask for something this server has never heard of: that is passed over.
        puzzles = if got.is_ok() { 0 } else { puzzles + 1 };
        match got {
            Ok(Up::Input { pads, .. }) if pads.len() > PADS_MAX => break "sent too many controls".into(),
            Ok(Up::Cmd(Cmd::Say(line))) if line.len() > SAY_MAX * 4 => break "sent too many words".into(),
            Ok(Up::Ping(t)) => {
                // Answered here, at once, so the round trip measures the network and not the tick.
                let f = Arc::new(net::frame(&Down::Pong(t)));
                queued.fetch_add(f.len(), Ordering::Relaxed);
                stats.bytes_out.fetch_add(f.len() as u64, Ordering::Relaxed);
                let _ = out.send(f);
                if tx.send(Ev::Up(conn, Up::Ping(t))).is_err() {
                    return;
                }
            }
            Ok(m) => {
                let bye = matches!(m, Up::Bye);
                if tx.send(Ev::Up(conn, m)).is_err() || bye {
                    return;
                }
            }
            Err(e) if puzzles > PUZZLES => break format!("sent nonsense: {e}"),
            Err(_) => {}
        }
    };
    let _ = tx.send(Ev::Gone(conn, why));
}

/// Two waiting ticks of controls become one: the presses of both, the holds of the later.
fn merge_oldest(q: &mut VecDeque<(u32, Input)>) {
    if let (Some(a), Some(b)) = (q.pop_front(), q.pop_front()) {
        q.push_front((b.0, latch(&a.1, &b.1)));
    }
}
/// Keeps every press that arrived since the last tick, and the latest of everything held.
fn latch(old: &Input, new: &Input) -> Input {
    Input {
        jump_hit: old.jump_hit || new.jump_hit,
        main_hit: old.main_hit || new.main_hit,
        alt_hit: old.alt_hit || new.alt_hit,
        use_hit: old.use_hit || new.use_hit,
        call_hit: old.call_hit || new.call_hit,
        dash: if new.dash != 0 { new.dash } else { old.dash },
        jump: new.jump || new.jump_hit || old.jump_hit,
        ..*new
    }
}
/// A tick has used the presses; what is held stays held until the player says otherwise.
fn spend(i: &mut Input) {
    (i.jump_hit, i.main_hit, i.alt_hit, i.use_hit, i.call_hit, i.dash) =
        (false, false, false, false, false, 0);
}
/// Numbers from a player are only trusted to be numbers.
fn sanitize(mut i: Input) -> Input {
    i.x = if i.x.is_finite() { i.x.clamp(-1.0, 1.0) } else { 0.0 };
    if !i.aim.is_finite() {
        i.aim = glam::Vec2::ZERO;
    }
    i.dash = i.dash.clamp(-1, 1);
    i
}
