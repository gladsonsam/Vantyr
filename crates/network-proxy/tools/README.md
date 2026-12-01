# Local load / recovery probe

`load_probe.py` drives an already built proxy executable over loopback only.
It is dependency free (Python 3 standard library) and performs no build, DNS,
trust, firewall or external network operation.

## Usage

    python3 load_probe.py --binary /absolute/path/to/executable [options]

Key options (all bounded, with hard caps):

- `--requests` (default 200, cap 5000) and `--concurrency` (default 8, cap 256)
- `--startup-timeout`, `--request-timeout`, `--shutdown-timeout` (seconds)
- `--no-resource-sampling` / `--resource-interval`
- `--no-overload`, `--overload-limit`, `--overload-holders`,
  `--overload-probes`, `--recovery-requests`

A single JSON document is written to stdout; diagnostics go to stderr. Exit
status is 0 when every functional check passes, 1 when a functional check
fails, and 2 on a setup error.

## What it checks

- Every accepted response carries the exact per-run expected payload.
- Success/failure latency percentiles, elapsed RPS and origin connection count.
- Linux max RSS and open FD samples from `/proc` (never the command environment).
- A separate overload phase: held transport connections exhaust a low limit,
  excess probes are dropped, then recovery requests succeed.
- SIGINT shutdown of each child, bounded exit with status 0, and full cleanup
  of processes, tasks and the private 0600 config directory.

No absolute performance threshold is asserted; timing figures are informational.
Limitations are included in the JSON output.
