# phpipam

phpIPAM from the terminal: a CLI (and, soon, a TUI) with a local cache per server.

## Usage

```sh
# Sign in. The password comes from PHPIPAM_PASSWORD or a prompt and is never saved.
phpipam login lab --url https://ipam.example.com --app-id tui --user admin
# Internal CA? Trust its certificate for this server (the system trust store is always used too).
phpipam login lab --url https://ipam.example.com --app-id tui --user admin --ca-file ./corp-ca.pem

phpipam cache sync                      # sections, subnets, folders, VLANs and locations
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

`docker compose -f dev/phpipam/compose.yml down -v` removes it.
