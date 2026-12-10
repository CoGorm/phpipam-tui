# phpipam

phpIPAM from the terminal: a CLI (and, soon, a TUI) with a local cache per site.

## Usage

```sh
# Sign in. The password comes from PHPIPAM_PASSWORD or a prompt and is never saved.
phpipam login lab --url https://ipam.example.com --app-id tui --user admin
# Internal CA? Trust its certificate for this site (the system trust store is always used too).
phpipam login lab --url https://ipam.example.com --app-id tui --user admin --ca-file ./corp-ca.pem

phpipam cache sync                      # sections, subnets, folders and VLANs into the local cache
phpipam subnets list [--section NAME] [--json]
phpipam ip find 10.10.1.10 [--json]     # live search, shows the subnet range and section
phpipam sites list [--json]
phpipam logout [--revoke]               # --revoke also kills the token on the server
```

`--site NAME` (or `PHPIPAM_SITE`) picks a site; otherwise the default site is used.

The API app in phpIPAM (Administration > API) should use "SSL with App code token" security.
phpIPAM keeps one API token per user, so `logout --revoke` signs out every API client using
that account.

### Files

| What | Where (Linux) | Notes |
| --- | --- | --- |
| Config | `~/.config/phpipam/config.toml` | sites and default site, no secrets |
| Tokens | `~/.local/share/phpipam/sessions/<site>.json` | mode 0600 |
| Cache | `~/.cache/phpipam/<site>/snapshot.json` | mode 0600 |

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
