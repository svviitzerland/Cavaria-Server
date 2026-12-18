# Cavaria Server: rules for agents

- Commit messages: Conventional Commits, as simple as possible (`feat(net): add join handshake`,
  `test(server): two clients see the same tile`), an optional 1-3 line body, then the trailer lines.
- Before each commit: `cargo fmt`, `cargo clippy --all-targets -- -D warnings` clean,
  `cargo test --release` passing.
- Lints live in `Cargo.toml` `[lints]`. Allow a lint only where needed, with a one-line reason.
- Keep README.md short and for hosts; build commands go in CONTRIBUTING.md, design in DESIGN.md.
- Tests only ever listen on 127.0.0.1.
- Run cargo with `nice -n 15`; never more than one cargo command at a time.
