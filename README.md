<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/images/lockup-vantyr-dark.svg">
    <img src=".github/images/lockup-vantyr.svg" alt="Vantyr" height="64">
  </picture>
</div>

<br />

**Self-hosted device monitoring, remote desktop, and network management built with Rust and React.** Windows and Linux agents feed a web dashboard with live desktops, activity history and searchable screen captures. Vantyr also integrates with UniFi networks for router setup, device inventory, and DNS controls. Features depend on the device platform, gateway support, and permissions.

> [!WARNING]
> Intended for **experimentation, not production**. The monitoring, remote-control, and keystroke features have privacy and security implications, and the code has had no professional security review. Use at your own risk.

## Features

- **Activity history**: App and website timelines, analytics, and Recall screen history with text search.
- **Live desktop**: H.264 streaming with MJPEG fallback and desktop audio on Windows.
- **Remote control**: Mouse, keyboard, clipboard, files, terminal and scripts, subject to device permissions.

- **Telemetry capture**: Window focus, URLs, AFK/active transitions and keystroke capture.

## Quick start (Docker)

For home DNS, ad blocking, UniFi setup and phone web protection, use the
[Home installation](deploy/home/README.md). The stack below is the original
desktop-agent deployment; it does not start the bundled Home DNS service.

```bash
cp .env.example .env  # Set POSTGRES_PASSWORD before starting.
docker compose up -d
```

On first launch, open the dashboard and create your parent account. Existing installations keep their current login. `ADMIN_PASSWORD` remains available for unattended setup.

## Repository layout

| Path | Description |
| --- | --- |
| `server/` | Rust API server backed by PostgreSQL. |
| `protocol/` | Shared server and agent message types. |
| `agent/` | Desktop agent and settings UI. |
| `frontend/` | React dashboard. |
| `crates/` | Network services and integrations. |
| `packages/` | Shared UI components and lint configuration. |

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

Run `just server`, `just frontend` or `just agent` to check individual components. Agent checks need the Linux desktop packages listed in the `justfile`, or the Windows toolchain.

## Documentation

See the [GitHub wiki](https://github.com/gladsonsam/Vantyr/wiki) for setup, configuration, usage and development guides.

## License

MIT. See [LICENSE](LICENSE).
