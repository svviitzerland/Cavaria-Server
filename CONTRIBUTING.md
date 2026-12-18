# Contributing

The server depends on the game crate by path, so keep both checkouts side by side:
`OpenSource/Cavaria` and `OpenSource/Cavaria-Server`.

```sh
cargo build --release
cargo test --release                                   # a real server on 127.0.0.1 with two players
cargo clippy --all-targets -- -D warnings
cargo run --release -- --bind 127.0.0.1 --bots 2       # try it with stand-in players
```

Join from the game with `cargo run --release -- --connect 127.0.0.1:7777 --name Ada` (in the
Cavaria checkout).

How it works, and what it does not do yet: [DESIGN.md](DESIGN.md).

Commits follow Conventional Commits (`feat(net): ...`, `fix(server): ...`, `test(server): ...`),
kept short. Lints must pass before committing.

## Layout
- `cavaria::net` (game repo): message types, framing, version, and the player's side of a
  connection (`net::remote`), shared by both ends so they cannot drift apart.
- `cavaria::sim::guests` (game repo): extra Lanterns in one `Game`.
- `src/lib.rs`: sockets, threads, the tick loop, who gets what.
- `src/bot.rs`: stand-in players over the real protocol.
- `src/main.rs`: the command line.
- `tests/two_players.rs`: a real server on 127.0.0.1 with players in the same process.
