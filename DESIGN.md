# Cavaria Server: design

How the server works and what it does not do yet. For building and testing see CONTRIBUTING.md.

## Overview
**Authoritative server, thin clients.** The server owns the `Game` and the save and steps it at
the game's fixed 60 Hz. Players send their controls every tick and their interface commands
(crafting, marks, perks, trades) as they happen; they never step the world themselves. This is
the simplest model that cannot desynchronise, and the sim is already split cleanly from drawing
(`Input` and `Cmd` in, `Fx` out), so nothing in the rules had to change.

**Each player steers a Kin.** In the game the person you steer is a Kin carrying the Lantern,
taken out of the colony while you steer them. A guest gets the same: an idle Kin near the first
campfire (or a newcomer if the colony is small), with their own pack. The first player to join steers the
world's own Lantern-bearer, so a single-player save hosted on a server is picked up where it was
left. When someone leaves, their Kin goes back to work and their pack goes into the Stores. If
the first player leaves, the next one takes over the world's Lantern.

**Rules reused by swapping, not rewritten.** Movement, digging, reach, cooldowns, placing, the
pack, death and going home all live on `Game::player`. For each guest, the server swaps
their `Player` into `Game::player`, applies their controls through the same code, and swaps back.
Every check the single-player game does (reach, tool tiers, cooldowns, placement rules) applies to
guests unchanged.

**Joining.** After a version handshake the server sends the whole world as a save, seen from the
player's own Kin: the same bytes as a save file, so the loader is the one the game already
trusts.

**Protocol 4.** Frames are a 4-byte length, a flag byte (lz4 or not) and postcard. Only
frames over 400 bytes are packed, and only when that makes them smaller. TCP with `TCP_NODELAY`;
each side writes everything waiting in one go. TCP delivers in order, so every delta is taken
against what was last *sent*: no acks needed.

- **Up:** controls as `Pad`s (buttons in bits, stick in a byte, pointer in 1/16 tile), numbered,
  two ticks to a frame (at once on a press). A `Ping` each second. Commands as they happen.
- **Down, 20 times a second, one `Tick` frame per player:** the last control number used (`ack`)
  and their own motion (fixed point) when it changed; their pack and gear when those changed,
  health and timers (`Vitals`) at most 4 times a second; Kin and creatures in sight (72 x 48
  tiles) as fixed-point places and a few bits, only those that changed, and those beyond 20 tiles
  only every other step; creatures out of sight as `gone`; drops, shots and Stores only when
  changed; ground as changed tiles against what everyone was sent (a whole chunk the first time a
  chunk changes, or past 160 tiles); cracks in sight, falling trees and their own fishing line when
  those changed; effects within earshot. Nothing changed: nothing sent, apart from a
  bare tick twice a second.
- **Whose effect is it.** The game marks what each person did or suffered
  (`Game::as_person`), and the server routes with the game's own rule, `net::heard_by`: pickups,
  panels and words a player's doing prompts go to them alone, a hurt shake to whoever was hurt, a
  world shake to everyone, and only a player's own blows arrive as `mine`. A guest's client shows
  its own blows at once and leaves out the server's copy. Seats are compared every step, so a
  Lantern passed on a fall is told too.
- **The slow part** (renown, rooms, clans, weather, the Kin in full) every 2 seconds, as patches of
  its pieces (the game, each Kin, the extras), each against the bytes sent before: unchanged head
  and tail kept, the middle XORed when the length held. Usually a few hundred bytes.
- **Who plays whom** (`Seats`) when it changes, one's own seat too, for name tags, the Kin panel,
  and what one may do (the host's perks, a keeper's commands). A seat's colour
  is `guest_color` of its Kin, the same colour its arrival trail has.
- **Arrivals** go to everyone, wherever they are: a fresh join drops in (`Style::Guest`, tagged
  with the name played under), a reconnect only hops. The joiner's own client holds its controls
  while landing, as the server does, so the guess stays right.

**Feel.** The client moves its own person at once with the server's own movement code
(`Game::predict`), keeps the numbered controls the server has not used, and when the server's
motion for `ack` differs from its guess, rewinds to it and replays the rest; what that moves on
screen is eased away over a few frames. Everyone else is drawn 100 ms in the past between two
updates, coasting along their last speed for up to 150 ms when one is late. The server uses one
tick of controls per tick; a queue that stays long is shortened by merging two ticks (presses
kept). Ping is measured by the reader threads and shown in the corner.

**Talk and commands.** A typed line goes up as it is (`Cmd::Say`) and the game reads it, the same
code as in a world of one. The server tells the game who plays (`Game::seat_voices`) whenever that
changes, types console lines with `Game::console`, and does what the game leaves for it to do
(`Ext::talk.asks`): send somebody away, name a keeper, save, stop, write a line to the log. Words
and answers are effects owned by the one they are for, so nothing is sent while nobody talks, and
a player who is behind still gets them. The host is whoever has the world's own Lantern and may
choose perks. A keeper is whom the owner named, by name and token (`src/keepers.rs`).

**Sessions.** Joining gives a session token, which the client keeps for that server and name.
Each side speaks at least once a second; 5 seconds of silence and the link is taken as dead. The
seat (Kin and pack) of someone whose link dropped is kept for 60 seconds: coming back with the
token takes it over at once (an old connection still open is closed). Without the token, a name
is taken only while its connection is alive and heard from in the last 3 seconds. The client
reconnects by itself (backoff 0.5 to 4 s, for a minute) and shows "Reconnecting..." meanwhile.

**Slow players.** Nobody is kicked for being slow. When more than 48 KB wait to go out to a
player, sending steps are skipped for them (effects dropped, missed ground sent whole later) until
they catch up. A write that makes no progress for 30 s, or 32 MB waiting, drops the link.

**Idle.** With nobody connected the main loop blocks on its event queue: no ticks, no timers,
no wake-ups (only the expiry of a held seat, if any). It saves when the last player leaves and
autosaves only when something changed. Ctrl+C and `stop` wake it through the same queue.

Measured on 127.0.0.1, two players, steady state (`cargo run --release --example netbench`):

| | |
|---|---|
| idle, KB/s down per player | about 1.8 |
| walking | about 2.2 |
| digging | about 2.1 |
| raid | about 2.2 |
| up | 0.6 to 0.7 |
| server wake-ups with nobody on | 0 |

Joining sends the world as a save (about 220 KB).

**Security basics.** Frames from players are capped at 64 KB and never decompressed; a length
prefix is checked before anything is allocated. Players over 400 frames a second or 8 controls a
frame are dropped. Each command is checked before it runs (`Game::allowed`): indices in range,
marks at most 96 tiles a side and near the player, Travel only from home to a real
destination, no ending the world, no orders to a Kin someone else steers. A typed line is at most
120 letters, six at once and then one every 1.2 seconds. Inputs are clamped and
non-finite numbers ignored. Names are cleaned. The handshake reads the protocol the way every
version writes it, so any client that is too old gets a readable refusal.

**Other versions.** A player of another version is welcome as long as each side still speaks the
other's protocol (`net::PROTOCOL` and `net::OLDEST`). A player whose tables of tiles, items,
recipes and creatures differ gets the server's with the `Welcome`. A message the server cannot
read is passed over, and only fifty in a row end the connection. The rules for changing messages
are in the game's `docs/NETWORK.md`.

## What works, and what does not yet
Works, and is tested (`cargo test --release`):
- two players join over TCP, both see the same dug tile, and each sees the other where they stand;
- leaving returns the Kin to the colony, and the save reflects it;
- a protocol too old is refused with a reason, and a game of today plays on a server of tomorrow
  (`tests/versions.rs`); a gigabyte frame claim is hung up on;
- nonsense commands (teleports, out-of-range slots, world-sized marks, ending the world) do nothing;
- autosave, save on stop, pause while nobody is connected;
- players talk, a quiet word reaches one only, a flood stops, a guest's `/give` does nothing, and a
  keeper is known again after a restart (`tests/talk.rs`);
- a guest sees who is ill, and what a Kin asks of them can be answered (`tests/life.rs`);
- reconnecting takes the old seat back, a silent client is dropped and its name freed, an empty
  server does not tick or wake, and play holds up through an in-process proxy with 120 ms each
  way, 60 ms jitter and a cut link (`tests/sessions.rs`).

Not yet:
- **Movement and swings are predicted, results are not.** A block breaks, a placed block appears
  and a blow lands only when the server says, so on a long link they show a round trip late.
- **Sieges follow the host.** A seal shrine siege checks the world's own Lantern for distance
  and falls.
- **Panels do not pause the world**, as they do alone. The world also does not stop for the pause
  menu; it stops only when nobody is connected.
- **One world sound for everyone.** Music and world sounds play for all players.
- **TCP only.** Head-of-line blocking makes a lost packet felt as a short pause; interpolation
  and coasting hide up to about 150 ms of it. A UDP transport with unreliable state would be the
  next step, but deltas would then need acknowledgements.
- **The client keeps every region it has been sent** in memory (about 1 MB each, unfolded).
- No accounts or passwords: anyone who can reach the port can join. Bind to a LAN address or use
  a firewall.
