# Contributing

The server depends on the game crate by path, so keep both checkouts side by side,
in folders named `Cavaria` and `Cavaria-Server`.

```sh
cargo build --release
cargo test --release                                   # a real server on 127.0.0.1 with two players
cargo clippy --all-targets -- -D warnings
cargo run --release -- --bind 127.0.0.1 --bots 2       # try it with stand-in players
```

Join from the game with `cargo run --release -- --connect 127.0.0.1:7777 --name Ada` (in the
Cavaria checkout).

## Releases
Release the game. This repository looks for a new game release three times an hour and does the rest
on its own: tests, playing with earlier releases (`scripts/versions.sh`), the release here and the
image on Docker Hub. It builds what is on `main`. It tries
for three hours. If it failed, mend it and run the Release workflow by hand with the game's tag.
GitHub stops the looking after 60 days without a commit here, until it is turned on again in the
Actions tab. Notes are not needed. To say something, write
`docs/releases/<tag>.md` before.

The image needs the secrets `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` in this repository. The
Docker workflow can be run by hand for a release that is out already.

How it works, and what it does not do yet: [DESIGN.md](DESIGN.md).

Commits follow Conventional Commits (`feat(net): ...`, `fix(server): ...`, `test(server): ...`),
kept short. Lints must pass before committing.

## Layout
- `cavaria::net` (game repo): message types, framing, version, and the player's side of a
  connection (`net::remote`), shared by both ends so they cannot drift apart.
- `cavaria::sim::guests` (game repo): extra Lanterns in one `Game`.
- `src/lib.rs`: sockets, threads, the tick loop, who gets what.
- `src/keepers.rs`: who may use every command, and the file that keeps their names.
- `src/bot.rs`: stand-in players over the real protocol, also on somebody else's server (`--visit`).
- `src/main.rs`: the command line.
- `tests/`: a real server on 127.0.0.1 with players in the same process (`two_players.rs`, `talk.rs`,
  `life.rs`), servers of other versions (`versions.rs`), and a bad line between them (`sessions.rs`).
