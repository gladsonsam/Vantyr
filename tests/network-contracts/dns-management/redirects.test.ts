import { describe, expect, test } from "bun:test";
import {
  EMPTY_REDIRECT,
  recordOfForm,
  redirectProblem,
} from "../../../frontend/src/features/network/dns/dnsRedirects";
import {
  quickRuleFor,
  quickRuleOperations,
} from "../../../frontend/src/features/network/dns/dnsQuickRules";
import {
  applyDnsOperations,
  defaultDnsRuntime,
} from "../../../frontend/src/api/dnsManagementValidation";
import type { DnsDesiredView } from "../../../frontend/src/api/types";
import type { NetworkEvent } from "../../../frontend/src/features/network/runtime/types";

const form = (name: string, target: string) => ({ ...EMPTY_REDIRECT, name, target });

describe("redirects", () => {
  test("the target decides the record type, and pasted URLs become names", () => {
    expect(recordOfForm(form("http://NAS.home/admin", "192.168.1.20"))).toEqual({
      type: "a",
      name: "nas.home.",
      ttl: 60,
      addr: "192.168.1.20",
    });
    expect(recordOfForm(form("nas.home", "fd00::20")).type).toBe("aaaa");
    expect(recordOfForm(form("media.home.", "nas.home"))).toMatchObject({
      type: "cname",
      name: "media.home.",
      target: "nas.home.",
    });
  });
  test("reports the field to fix, whichever record comes first", () => {
    const check = (
      name: string,
      target: string,
      before = [] as ReturnType<typeof recordOfForm>[],
    ) =>
      redirectProblem(
        form(name, target),
        [...before, recordOfForm(form(name, target))],
        before.length,
      )?.field ?? null;
    expect(check("", "1.2.3.4")).toBe("name");
    expect(check("nas.home", "")).toBe("target");
    expect(check("nas.home", "999.1.1.1")).toBe("target");
    expect(check("nas home", "1.2.3.4")).toBe("name");
    expect(check("nas.home", "1.2.3.4")).toBeNull();
    const existing = [recordOfForm(form("nas.home", "1.2.3.4"))];
    expect(check("nas.home", "1.2.3.4", existing)).toBe("name");
    expect(check("nas.home", "other.home", existing)).toBe("name");
    // Editing the first record into a clash with the second is caught too.
    const edited = form("nas.home", "other.home");
    expect(redirectProblem(edited, [recordOfForm(edited), existing[0]!], 0)?.field).toBe("name");
  });
});

describe("block and allow from the query log", () => {
  const view = (config: DnsDesiredView["config"], config_version = 1) =>
    ({ config, config_version }) as DnsDesiredView;
  const base = view({
    sources: [],
    catalog: null,
    selected_services: [],
    runtime: { ...defaultDnsRuntime(), custom_rules: "||mine.example^" },
  });
  const event = (subject: string, verdict: string, dns: object = {}) =>
    ({
      subject,
      verdict,
      effect: verdict,
      decision: verdict,
      source: "dns",
      dns,
    }) as never as NetworkEvent;
  const allowed = event("ads.example.com", "allow", { filterBlocked: false });
  const byList = event("cdn.example.com", "deny", {
    filterBlocked: true,
    filterSourceKind: "list",
  });
  const run = (e: NetworkEvent, from: DnsDesiredView) => {
    const rule = quickRuleFor(e, from, true);
    if (rule?.state !== "offer") throw new Error("no offer");
    const result = applyDnsOperations(from.config, quickRuleOperations(rule, from));
    expect(result.errors).toEqual([]);
    return view(result.config, from.config_version + 1);
  };

  test("blocking is offered once, covers subdomains and can be undone", () => {
    const blocked = run(allowed, base);
    expect(blocked.config.selected_services).toEqual(["custom-domains"]);
    expect(quickRuleFor(allowed, blocked, true)).toMatchObject({
      label: "Now blocked",
      undo: { kind: "unblock", domain: "ads.example.com" },
    });
    const child = event("x.ads.example.com", "deny", {
      filterBlocked: true,
      filterSourceKind: "service",
      filterSourceId: "custom-domains",
    });
    expect(quickRuleFor(child, blocked, true)).toMatchObject({
      kind: "unblock",
      domain: "ads.example.com",
    });
    expect(run(child, blocked).config.selected_services).toEqual([]);
  });
  test("allowing adds an exception, keeps other rules, and blocking withdraws it", () => {
    const open = run(byList, base);
    expect(open.config.runtime.custom_rules).toBe("||mine.example^\n@@||cdn.example.com^");
    expect(quickRuleFor(byList, open, true)).toMatchObject({ label: "Now allowed" });
    const done = quickRuleFor(byList, open, true);
    if (done?.state !== "done" || !done.undo) throw new Error("no undo");
    const undone = applyDnsOperations(open.config, quickRuleOperations(done.undo, open));
    expect(undone.config.runtime.custom_rules).toBe("||mine.example^");
    const again = run(event("cdn.example.com", "allow", { filterBlocked: false }), open);
    expect(again.config.runtime.custom_rules).toBe("||mine.example^");
  });
  test("offers nothing it cannot change", () => {
    expect(
      quickRuleFor(event("a.example", "deny", { filterBlocked: false }), base, true),
    ).toBeNull();
    expect(quickRuleFor(byList, base, false)).toBeNull();
    expect(quickRuleFor(event("", "allow"), base, true)).toBeNull();
    const app = { filterBlocked: true, filterSourceKind: "service", filterSourceId: "youtube" };
    expect(quickRuleFor(event("youtube.com", "deny", app), base, true)).toBeNull();
  });
});
