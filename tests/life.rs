//! The life of the Kin over a real link: who is ill, who asks for what, and the answer.
use cavaria::net::remote::{self, Remote};
use cavaria::sim::asks::Want;
use cavaria::sim::body::DT;
use cavaria::sim::game::{Cmd, Game};
use cavaria::sim::player::Input;
use cavaria::sim::save;
use cavaria_server::{Config, start};
use glam::vec2;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

fn play(net: &mut Remote, g: &mut Game, ticks: u32, mut until: impl FnMut(&Game) -> bool) -> bool {
    for _ in 0..ticks {
        net.poll(g);
        g.fx.clear();
        net.input(g, &Input::default(), 0);
        assert!(net.closed.is_none(), "connection closed: {:?}", net.closed);
        if until(g) {
            return true;
        }
        std::thread::sleep(Duration::from_secs_f32(DT));
    }
    false
}

#[test]
fn a_player_sees_who_is_ill_and_answers_an_ask() {
    let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("life-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    // A world where someone is ill and someone else is on their way with a wish.
    let mut g = Game::new(7);
    g.step(&Input::default());
    // Nobody falls ill in the first two days.
    (g.day, g.time) = (4, 0.3);
    while g.kin.len() < 3 {
        let at = g.player.body.pos;
        g.spawn_kin(at);
    }
    let ill = g.kin[0].id;
    assert!(g.sicken(0, 0));
    g.kin[1].body.pos = g.player.body.pos + vec2(1.0, 0.0);
    g.ask_now(1, Want::Food);
    save::write_atomic(&data.join("shared.cav"), &save::encode(&g)).unwrap();
    let cfg = Config {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        world: "shared".into(),
        data: data.clone(),
        log: false,
        ..Config::default()
    };
    let srv = start(cfg).expect("server starts");
    let s = remote::connect(&srv.addr.to_string(), "Ada").expect("join");
    let (mut net, mut game) = (s.remote, s.game);
    assert!(play(&mut net, &mut game, 300, |g| g.ill(ill).is_some()), "the illness is not on their screen");
    assert!(play(&mut net, &mut game, 900, |g| g.asking_me().is_some()), "nobody came to ask");
    net.command(Cmd::Answer(false));
    assert!(play(&mut net, &mut game, 400, |g| g.ext.life.ask.is_none()), "the answer was not heard");
    net.leave();
    srv.stop();
    let _ = std::fs::remove_dir_all(&data);
}
