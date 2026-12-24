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
| `--keepers` | Players who may use every command, like `"Ada, Bram"` | none |
| `--version` | Install a set release, like `v0.2.2` or `v0.2.3-beta.1` | newest stable |
| `--no-auto-update` | Do not update by itself | updates |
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

## Versions

The server looks for a new release once an hour and moves on by itself while nobody plays. It puts
a copy of the world in `/var/lib/cavaria/backups` first, and goes back if the new version does not
start. Turn this off with `--no-auto-update`. A server from before v0.2.2 gets it with
`--update --auto-update`.

Players need not have the same version as the server. The list of servers in the game shows who can
join. If one side is too old, it says which one has to update. v0.2.1 and older are too old.

## Docker

```sh
docker run -d --name cavaria -p 7777:7777 -v cavaria:/data \
  --restart unless-stopped nginrhq/cavaria-server
```

For x86_64 and ARM. The world is in the volume `cavaria`. Every option above is an environment
variable too, like `-e CAVARIA_WORLD=friends -e CAVARIA_MAX=6`. There is a
[docker-compose.yml](docker-compose.yml) to start from:

| Task | Command |
| --- | --- |
| Start | `docker compose up -d` |
| Update | `docker compose pull && docker compose up -d` |
| See the log | `docker compose logs -f` |
| Is it well? | `docker compose exec cavaria /usr/local/bin/cavaria-server --status` |

Tags: `latest`, a version like `0.2.2`, and `0.2` for the newest of its line.

If you use a folder of your own instead of a volume, it has to belong to user 65532.

## Windows or by hand

Download `cavaria-server` for your system from
[Releases](https://github.com/svviitzerland/Cavaria-Server/releases) and run:

```sh
cavaria-server --port 7777
```

A new world is made in `./data`. Run `cavaria-server --help` for every option. Ctrl+C saves and
stops.

## Commands and keepers

Players talk and type commands in the game. Everybody may use commands like `/who` and `/where`.
Commands like `/give`, `/time` and `/kick` are for keepers, the players you name.

While the server runs in a window, type commands there and press Enter. Every command works
without its slash, like `time night` or `give torch 10 Ada`. These help most:

| Command | What it does |
| --- | --- |
| `help` | Lists the commands. `help give` tells about one |
| `who` | Tells who plays and where they are |
| `say Back in five minutes` | Says something to everybody |
| `keeper Ada` | Lets Ada use every command. `keeper Ada off` takes it back |
| `kick Ada` | Sends Ada away |
| `save` | Saves the world now |
| `stop` | Saves and stops |

Keepers are kept in `<world>.keepers` beside the save, one name a line. Start the server with
`--keepers "Ada, Bram"`, or write the names there and restart. The service has no window, so that
is the way to do it there: `/var/lib/cavaria/world.keepers`.

A keeper is known by name and by a token their game keeps. The first to join under a new keeper's
name gets the token, so name people shortly before they join. If a keeper comes from another
machine, type `keeper Ada` again while they play, or take the token out of the file and restart.

The log shows what is said to everybody and the commands of keepers. What is said to one player
only is not in it.

## Join

In the game, open **Multiplayer**, click **Join a Server**, enter the server's address and join.

## Licence

MIT.
