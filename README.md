# phpipam

phpIPAM from the terminal: an interactive TUI and a CLI, sharing a local cache per server.
Read-only: it never changes anything in phpIPAM.

![Dashboard](docs/screenshots/dashboard.png)

## Install

Download a build for Linux (x86_64, arm64) or macOS (Apple silicon) from
[Releases](https://github.com/CoGorm/phpipam-tui/releases), unpack it and put `phpipam` on your `PATH`.
Or build from source with `cargo install --git https://github.com/CoGorm/phpipam-tui`.

Maintainers: bump `version` in `Cargo.toml`, merge, then push a matching tag (`git tag v0.4.0 && git push origin v0.4.0`).
The Release workflow runs the tests, builds every target and publishes the release.

## TUI

Run `phpipam` with no arguments (or `phpipam tui`, or `phpipam -s lab` to open one server
directly).

1. **Servers.** Pick a saved phpIPAM server, sign in (the password is used once and never
   saved), or add one with `a`. `●` signed in and cached, `○` signed in but not cached yet, `✖`
   needs sign-in. `r` refreshes a cache, `d` deletes it, `l` signs out on this computer only.
2. **Dashboard.** A tree on the left, server > location > section > subnet (nested by master
   subnet; the location level appears when the server has phpIPAM locations). The main pane
   shows totals, IPv4 usage, hot subnets (85% or more used) and recently edited addresses and
   subnets, all for whatever is selected in the tree.
3. **Address table.** `Enter` on a subnet, in the tree or the hot list, shows its addresses with
   state, MAC, owner and description, and the runs of free addresses between them.

`/` finds subnets and addresses by IP, range, hostname, MAC, owner or description. `Tab`
switches between tree and main pane, `Esc` goes back, `?` lists every key, `q` quits.

Everything is drawn from the local cache, so it opens instantly and works offline; `r` syncs
in the background. Usage is addresses in the cache against usable hosts (a master subnet counts
the addresses in the subnets under it). "Recently edited" uses phpIPAM's edit dates, which
phpIPAM sets on updates only, not on create.

| Servers | Address table | Find |
| --- | --- | --- |
| ![Servers](docs/screenshots/servers.png) | ![Address table](docs/screenshots/subnet.png) | ![Find](docs/screenshots/find.png) |

## CLI


## Usage

```sh
# Sign in. The password comes from PHPIPAM_PASSWORD or a prompt and is never saved.
phpipam login lab --url https://ipam.example.com --app-id tui --user admin
# Internal CA? Trust its certificate for this server (the system trust store is always used too).
phpipam login lab --url https://ipam.example.com --app-id tui --user admin --ca-file ./corp-ca.pem

phpipam cache sync                      # sections, subnets, folders, VLANs, locations and addresses
phpipam subnets list [--section NAME] [--location NAME] [--json]
phpipam locations list [--json]         # phpIPAM locations, with subnet counts
phpipam ip find 10.10.1.10 [--json]     # live search, shows the subnet range and section
phpipam servers list [--json]
phpipam logout [--revoke]               # --revoke also kills the token on the server
```

A "server" is one phpIPAM instance you sign in to, saved under a short name such as `lab` or
`prod`. (It has nothing to do with phpIPAM's own Sites/Locations.) `--server NAME` (or
`PHPIPAM_SERVER`) picks one; otherwise the default server is used.

phpIPAM's own sites are its **locations** (Administration > Locations). Each server has one
local cache, and within it every subnet carries its location, so `--location` filters
`subnets list`, and `ip find` shows each hit's location (the address's own, else its subnet's).
`cache sync` always pulls the whole server: phpIPAM returns every subnet with its location in a
single request, so syncing one location at a time would not be cheaper.

Upgrading from 0.1: "sites" were renamed to "servers". The old config keys are migrated
automatically the first time the config is read, and `sites list`, `--site` and `PHPIPAM_SITE`
still work as aliases. Tokens and cache need no changes.

The API app in phpIPAM (Administration > API) should use "SSL with App code token" security.
phpIPAM keeps one API token per user, so `logout --revoke` signs out every API client using
that account.

### Read-only

phpipam never changes anything in phpIPAM. The only requests it can make are:

- `GET` on a fixed list of read endpoints (sections, subnets, folders, VLANs, locations, addresses, address states, address search)
- `POST /api/<app>/user/` to sign in, which gets a token
- `DELETE /api/<app>/user/` for `logout --revoke`, which drops that token

This is enforced in code: every request goes through one function that checks
[`src/readonly.rs`](src/readonly.rs) before anything reaches the network, and there is no way to
send PUT or PATCH at all. Reads are an allowlist rather than "any GET", because phpIPAM has GET
endpoints with side effects (`GET /addresses/{id}/ping/` writes the address's last-seen time).

It is tested three ways: unit tests of the allowlist, an end-to-end test that runs every command
against a recording mock (`tests/readonly.rs`), and `dev/phpipam/readonly-check.sh`, which runs
every command against a real phpIPAM, and drives the TUI in tmux (sync, browse, find, sign in),
through a read-write API app so only the guard stops a write, and checks that no table changed and that the TLS proxy saw
only allowed requests. CI runs all three.

For a second layer of protection, create the API app in phpIPAM with **Read** permission; phpIPAM
then rejects any write from it, whatever the client does.

### Files

| What | Where (Linux) | Notes |
| --- | --- | --- |
| Config | `~/.config/phpipam/config.toml` | servers and default server, no secrets |
| Tokens | `~/.local/share/phpipam/sessions/<server>.json` | mode 0600 |
| Cache | `~/.cache/phpipam/<server>/snapshot.json` | mode 0600 |

## Development

`cargo test` runs offline. The API tests use responses recorded from a real phpIPAM 1.9.3
(`tests/fixtures/`).

To try the CLI against a real phpIPAM, start a throwaway one with Docker:

```sh
dev/phpipam/setup.sh
PHPIPAM_PASSWORD='Secret123!' cargo run -- login lab --url https://localhost:8443 \
  --app-id tui --user Admin --ca-file "$PWD/dev/phpipam/tls/ca.crt"
cargo run -- cache sync
```

`dev/phpipam/readonly-check.sh` then proves the read-only guarantee against it.
`docker compose -f dev/phpipam/compose.yml down -v` removes it.
