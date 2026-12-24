# Home installation

Vantyr with its built-in DNS server, for a **new** installation. An existing
installation keeps its own Compose file and data; do not point it at this one.

## Start

You need Docker, and TCP and UDP port 53 free on the machine's LAN address.

```bash
cp env.example .env && chmod 600 .env
docker compose up -d
```

Set these in `.env` first:

| Setting | Value |
| --- | --- |
| `POSTGRES_PASSWORD` | A random hexadecimal password: `openssl rand -hex 32`. |
| `DNS_LISTEN_ADDRESS` | This machine's own LAN address, not the router's. |

Open the dashboard on port 9000 and create the parent account. The DNS server
connects by itself and starts answering once the home is set up.

The dashboard listens on localhost only. To reach it from other devices, put an
HTTPS reverse proxy in front and set `ENFORCE_HTTPS=true`. `DASHBOARD_ADDRESS`
changes the address it listens on.

## Router

Connect UniFi under **Network → Router** and choose the networks to protect. The
router keeps handing out addresses; Vantyr only changes its DNS setting. With
another router, set its DNS server to `DNS_LISTEN_ADDRESS` yourself.

## Web protection on phones

This is optional and needs a secure address. Set `PUBLIC_BASE_URL` to the
dashboard's HTTPS address and `TRUSTED_PROXY_CIDRS` to the reverse proxy's exact
address, not the whole LAN. Then add a phone under **Network → Web protection**.
Phones connect on TCP port 15354.

## Updates and backups

```bash
docker compose pull && docker compose up -d
```

Back up the database and the named volumes together. `web-keys`, `router-keys`
and `dns-state` hold keys and saved settings that cannot be recreated. An older
image cannot open a database that a newer one has upgraded.

If the app stops, the DNS server keeps running with its last saved settings.

To build the image yourself, run `docker build -f server/Dockerfile -t my-vantyr .`
at the repository root and set `VANTYR_IMAGE=my-vantyr`.
