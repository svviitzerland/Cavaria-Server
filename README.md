# Cavaria Server

Host a shared world of [Cavaria](https://github.com/svviitzerland/Cavaria) for your friends.
The server keeps the world and its save. Each player who joins steers a Kin of their own in the
same colony.

## Install on Linux

One line on any Linux machine with systemd (a VPS, a home server, a Raspberry Pi 4 or newer):

```sh
curl -fsSL https://raw.githubusercontent.com/svviitzerland/Cavaria-Server/main/install.sh | sudo bash
```

It picks the right build for your machine (x86_64 or ARM), checks the download, and starts the
server as a service that comes back after a reboot. At the end it prints the address players join.

To choose settings, add them after `bash -s --`:

```sh
curl -fsSL https://raw.githubusercontent.com/svviitzerland/Cavaria-Server/main/install.sh \
  | sudo bash -s -- --port 7777 --world friends --max 6 --motd "Our mountain"
```

| Option | What it does | Default |
| --- | --- | --- |
| `--port` | Port players connect to | `7777` |
| `--world` | World name. A new one is made if it does not exist | `world` |
| `--seed` | Seed for a new world | random |
| `--max` | Most players at once | `8` |
| `--motd` | Line shown in players' server lists | none |
| `--version` | Install a set release, like `v0.1.0` or `v0.1.1-beta.1` | newest stable |
| `--no-service` | Only install the program | |

If your server is in the cloud, also open the port (TCP 7777) in its firewall or security group.

## Run it

| Task | Command |
| --- | --- |
| Update to the newest release | `curl -fsSL https://raw.githubusercontent.com/svviitzerland/Cavaria-Server/main/install.sh \| sudo bash -s -- --update` |
| See the log | `journalctl -u cavaria-server -f` |
| Restart | `sudo systemctl restart cavaria-server` |
| Stop | `sudo systemctl stop cavaria-server` |
| Change settings | edit `/etc/cavaria-server.conf`, then restart |
| Remove | `curl -fsSL https://raw.githubusercontent.com/svviitzerland/Cavaria-Server/main/install.sh \| sudo bash -s -- --uninstall` |

Saves live in `/var/lib/cavaria` and are kept when you update or remove the server. To host a
world you made alone, copy its save (for example `world0.cav`) there as `<world>.cav` and restart.

Players need the same version of the game as the server. The game shows its version in the
bottom right of the title screen.

## Windows or by hand

Download `cavaria-server` for your system from
[Releases](https://github.com/svviitzerland/Cavaria-Server/releases) and run:

```sh
cavaria-server --port 7777
```

A new world is made in `./data`. Run `cavaria-server --help` for every option. While it runs,
type `list`, `save` or `stop`. Ctrl+C saves and stops.

## Join

In the game, open **Multiplayer**, click **Join a Server**, enter the server's address and join.

## Licence

MIT.
