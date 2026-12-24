<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/images/lockup-vantyr-dark.svg">
    <img src=".github/images/lockup-vantyr.svg" alt="Vantyr" height="64">
  </picture>
</div>

<br />

**Self-hosted device monitoring, remote desktop and home network control, built with Rust and React.** Agents on Windows and Linux feed a web dashboard with live desktops, activity history and searchable screen captures. A built-in DNS server blocks ads and unwanted sites for the whole home, and a UniFi connection shows every device on the network.

> [!WARNING]
> Intended for **experimentation, not production**. The monitoring, remote-control, and keystroke features have privacy and security implications, and the code has had no professional security review. Use at your own risk.

## Features

- **Live desktop**: H.264 video with MJPEG fallback, plus sound from Windows devices.
- **Remote control**: Mouse, keyboard, clipboard, files, terminal and scripts.
- **Activity**: App and website timelines, keystrokes, idle time, and Recall screen history with text search.
- **Devices**: System details, resource graphs, installed software, logs and automatic agent updates.
- **Rules**: Alerts, app and internet blocking, and scheduled scripts, with notifications by browser, email, chat apps or webhook.
- **DNS**: Ad and site blocking, block lists, SafeSearch, redirects, per-device rules and a query log.
- **Network**: UniFi router setup, a list of all devices, traffic by app, and optional web protection for phones.
- **Accounts**: Admin, operator and viewer roles, single sign-on (OIDC), two-factor sign-in and an audit log.

What works depends on the device, the router and the permissions you give. Linux agents are newer and support less than Windows.

## Quick start (Docker)

There are two setups. Both use the same server image.

**Devices only.** From the repository root:

```bash
cp .env.example .env  # Set POSTGRES_PASSWORD before starting.
docker compose up -d
```

**Devices plus home DNS and web protection.** Follow the [home installation guide](deploy/home/README.md).

Then open the dashboard on port 9000 and create your account. Windows and Linux agents are on the [releases page](https://github.com/gladsonsam/Vantyr/releases).

## Repository layout

| Path | Description |
| --- | --- |
| `server/` | Rust API server backed by PostgreSQL. |
| `protocol/` | Shared server and agent message types. |
| `agent/` | Desktop agent and settings UI. |
| `frontend/` | React dashboard. |
| `crates/` | DNS server, web proxy, UniFi connection and shared network code. |
| `packages/` | Shared UI components and lint configuration. |
| `deploy/home/` | Docker setup with the built-in DNS server. |
| `tests/`, `tools/` | Frontend and contract tests, and release and backup scripts. |

## Development

Install JavaScript dependencies with `npm ci` at the repository root. Run `just` to list the recipes in the [`justfile`](justfile).

```bash
just db-up         # Start a test database and print its connection URL.
just quick         # Run formatting, lint and type checks.
just check         # Run the broader local checks.
just dev           # Start the dashboard dev server.
just demo          # Start the dashboard with mock data.
just sqlx-prepare  # Refresh the SQLx cache after query changes.
```

Run `just server`, `just frontend` or `just agent` to check one part. The server tests need the database from `just db-up` and [cargo-nextest](https://nexte.st). Agent checks need the Linux desktop packages listed in the `justfile`, or the Windows toolchain.

## Documentation

See the [GitHub wiki](https://github.com/gladsonsam/Vantyr/wiki) for setup, configuration, usage and development guides.

## License

MIT. See [LICENSE](LICENSE).
