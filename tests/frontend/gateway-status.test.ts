import { describe, expect, test } from "bun:test";
import type {
  DnsReportedStatus,
  DnsSourceStatus,
  NetworkGateway,
} from "../../frontend/src/api/types";
import { listProblem } from "../../frontend/src/features/network/dns/listStatus";
import {
  blockingStatus,
  dnsGatewayViews,
  gatewayStatus,
  overallState,
} from "../../frontend/src/features/network/gateways/gatewayStatus";

const NOW = new Date(2026, 11, 28, 12, 0, 0).getTime();
const ago = (minutes: number) => new Date(NOW - minutes * 60_000).toISOString();

const gateway = (patch: Partial<NetworkGateway> = {}): NetworkGateway => ({
  id: "gw",
  household_id: "home",
  kind: "dns",
  label: "DNS",
  enabled: true,
  capabilities: [],
  last_seen_at: ago(1),
  revoked_at: null,
  created_at: ago(9999),
  updated_at: ago(9999),
  ...patch,
});

const list = (patch: Partial<DnsSourceStatus> = {}): DnsSourceStatus => ({
  id: "ads",
  download: "fresh",
  checked_at: ago(5),
  fetched_at: ago(5),
  content_changed_at: null,
  next_due_at: null,
  stale: false,
  failure_count: 0,
  cooldown_until: null,
  last_error: null,
  bytes: 1,
  rule_count: 1000,
  downloaded_sha256: null,
  ...patch,
});

function report(
  version: number | null,
  {
    minutes = 0,
    error = null,
    sources = [list()],
  }: {
    minutes?: number;
    error?: string | null;
    sources?: DnsSourceStatus[];
  } = {},
): DnsReportedStatus {
  return {
    config_version: version ?? 0,
    body_sha256: "",
    report_id: "",
    reported_at: ago(minutes),
    received_at: ago(minutes),
    applied:
      version === null
        ? null
        : {
            config_version: version,
            body_sha256: "",
            generation: 1,
            filter_generation: 1,
            filter_identity: "",
            applied_at: ago(minutes),
            last_error: error,
          },
    sources,
  };
}

const state = (status: DnsReportedStatus | null, saved: number | null, row = gateway()) =>
  gatewayStatus({ gateway: row, dns: { status, saved } }, NOW).state;

describe("gatewayStatus", () => {
  test("goes by the settings in use, against the ones that are saved", () => {
    expect(state(report(4), 4)).toBe("current");
    expect(state(report(3), 4)).toBe("updating");
    expect(state(report(3, { error: "refused" }), 4)).toBe("failed");
  });

  test("a report counts as a sign of life when the gateway row was never touched", () => {
    const result = gatewayStatus(
      { gateway: gateway({ last_seen_at: null }), dns: { status: report(4), saved: 4 } },
      NOW,
    );
    expect(result.label).toBe("Up to date");
    expect(result.lastSeen).toBe(ago(0));
  });

  test("block list trouble is not a gateway problem", () => {
    expect(state(report(4, { error: "response for source ads exceeded the limit" }), 4)).toBe(
      "current",
    );
  });

  test("tells silent, never seen, not reading settings, off and revoked apart", () => {
    expect(state(report(4, { minutes: 60 }), 4, gateway({ last_seen_at: ago(60) }))).toBe("silent");
    expect(state(null, 4, gateway({ last_seen_at: null }))).toBe("new");
    expect(state(null, 4)).toBe("detached");
    expect(state(report(4), 4, gateway({ enabled: false }))).toBe("off");
    expect(state(report(4), 4, gateway({ revoked_at: ago(1) }))).toBe("revoked");
  });

  test("a DNS gateway that never sends policy reports is still up to date", () => {
    const desired = { revision: 9 } as never;
    expect(
      gatewayStatus({ gateway: gateway(), dns: { status: report(4), saved: 4 }, desired }, NOW)
        .state,
    ).toBe("current");
    expect(gatewayStatus({ gateway: gateway({ kind: "proxy" }), desired }, NOW).state).toBe(
      "updating",
    );
  });
});

describe("a DNS gateway with a policy", () => {
  const dns = { status: report(4), saved: 4 };
  const observed = (patch: object) =>
    gatewayStatus(
      {
        gateway: gateway(),
        dns,
        desired: { revision: 9 } as never,
        observation: {
          reportedAt: ago(1),
          reportedAppliedRevision: "8",
          reportedFailure: null,
          reportedCapabilities: ["config-read"],
          ...patch,
        } as never,
      },
      NOW,
    );

  test("has the same state on pages that load the policy report and pages that do not", () => {
    const without = gatewayStatus({ gateway: gateway(), dns }, NOW);
    expect(observed({})).toEqual(without);
    expect(observed({ reportedFailure: "bad" }).state).toBe(without.state);
  });

  test("still says when the policy could not be used", () => {
    expect(observed({ reportedFailure: "bad" }).problem).toBe("It couldn’t use its policy.");
  });
});

describe("blockingStatus", () => {
  const blocking = (status: DnsReportedStatus | null, saved = 4, row = gateway(), other = false) =>
    blockingStatus(
      dnsGatewayViews(
        { desired_version: saved, gateways: [{ gateway_id: "gw", status }] },
        [row],
        [],
        NOW,
      ),
      saved,
      other,
    );

  test("is on while a gateway blocks, also with a list in trouble or a refused change", () => {
    expect(blocking(report(4))).toEqual({ label: "On", tone: "text-success" });
    expect(blocking(report(3, { error: "refused" })).label).toBe("On");
    const failing = list({ download: "failed_with_last_good", last_error: "HTTP 500" });
    expect(blocking(report(4, { sources: [failing] }))).toMatchObject({
      label: "On",
      note: "1 list has a problem",
    });
  });

  test("says why it is not on", () => {
    expect(blocking(report(4, { sources: [] })).label).toBe("Nothing is blocked yet");
    expect(blocking(report(4, { sources: [] }), 4, gateway(), true).label).toBe("On");
    expect(blocking(report(4, { minutes: 60 }), 4, gateway({ last_seen_at: ago(60) })).label).toBe(
      "The DNS gateway isn’t reporting",
    );
    expect(blocking(null, 4, gateway({ last_seen_at: null })).label).toBe(
      "No DNS gateway connected",
    );
    expect(blocking(report(4), 4, gateway({ enabled: false })).label).toBe(
      "No DNS gateway connected",
    );
  });

  test("one working gateway is enough", () => {
    expect(overallState([{ state: "silent" }, { state: "current" }])).toBe("current");
    expect(overallState([{ state: "new" }])).toBe("none");
  });
});

describe("listProblem", () => {
  const detail = (patch: Partial<DnsSourceStatus>) =>
    listProblem(list({ download: "failed_with_last_good", ...patch }), new Date(NOW))?.detail;
  const old = new Date(2026, 11, 20, 9, 0, 0);
  const date = old.toLocaleDateString([], { day: "numeric", month: "short" });

  test("says what happened and which copy is in use, never the raw error", () => {
    const fetched_at = old.toISOString();
    expect(
      detail({
        fetched_at,
        last_error: "response for source ads exceeded the 8 MiB byte limit (9437184 bytes)",
      }),
    ).toBe(`This list is too big. Still using the copy from ${date}.`);
    expect(detail({ fetched_at, last_error: "transport failure for source ads: dns error" })).toBe(
      `Couldn’t download. Still using the copy from ${date}.`,
    );
    expect(
      detail({
        download: "unavailable",
        fetched_at: null,
        rule_count: null,
        last_error: "HTTP 404 for source ads",
      }),
    ).toBe("The website no longer offers this list. It isn’t blocking anything.");
  });

  test("is quiet about lists that work or wait for the gateway", () => {
    expect(listProblem(list())).toBeNull();
    expect(
      listProblem(list({ download: "unavailable", last_error: "desired config is not applied" })),
    ).toBeNull();
  });
});
