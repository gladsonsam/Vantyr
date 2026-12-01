import { describe, expect, test } from "bun:test";
import {
  applyDnsOperations,
  defaultDnsRuntime,
  validateDnsAccess,
  validateDnsDevice,
  validateDnsRuntime,
  validateDnsUpstreams,
  validDnsClientNetwork,
} from "../../../frontend/src/api/dnsManagementValidation";
import { formOf, runtimeOf } from "../../../frontend/src/features/network/dns/dnsRuntimeForm";
import type {
  DnsAccessSettings,
  DnsDeviceSettings,
  DnsManagementConfig,
  DnsUpstreamSettings,
} from "../../../frontend/src/api/types/dnsManagement";
const upstream: DnsUpstreamSettings = {
  primary: { mode: "plain", upstreams: ["9.9.9.9:53"] },
  fallback: null,
  routes: [],
  strategy: "round_robin",
  concurrency: 1,
};
const access: DnsAccessSettings = {
  clients: { allowed_clients: ["192.168.1.0/24"], blocked_clients: [] },
  rate_limit: { enabled: true, queries_per_second: 20, burst: 40 },
  limit_exemptions: [],
  refuse_any: true,
};
const device: DnsDeviceSettings = {
  client_addresses: ["192.168.1.25"],
  upstream_settings: upstream,
  filtering_enabled: false,
  log_queries: false,
  safe_search: null,
};
const id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
describe("DNS settings contracts", () => {
  test("validates groups and disallows encrypted downgrade fallbacks", () => {
    expect(validateDnsUpstreams(upstream)).toEqual([]);
    expect(
      validateDnsUpstreams({
        ...upstream,
        primary: { mode: "plain", upstreams: ["dns.example:53"] },
      }).length,
    ).toBeGreaterThan(0);
    expect(
      validateDnsUpstreams({
        ...upstream,
        primary: {
          mode: "encrypted",
          upstreams: [
            {
              scheme: "h3",
              bootstrap: "9.9.9.9",
              port: 443,
              server_name: "dns.example",
              path: "/dns-query",
              ca_pem: null,
            },
          ],
        },
        fallback: upstream.primary,
      }).length,
    ).toBeGreaterThan(0);
  });
  test("checks client bindings and rate ranges", () => {
    expect(validateDnsAccess(access)).toEqual([]);
    expect(validateDnsDevice(device)).toEqual([]);
    expect(
      validateDnsAccess({ ...access, rate_limit: { ...access.rate_limit, burst: 0 } }).length,
    ).toBeGreaterThan(0);
    for (const raw of ["192.168.1.25", "192.168.1.0/24", "fd00::/64"])
      expect(validDnsClientNetwork(raw)).toBe(true);
    for (const raw of ["host.example", "192.168.1.1/33", "fd00::/129", "1.2.3.4/-1"])
      expect(validDnsClientNetwork(raw)).toBe(false);
    expect(validateDnsDevice({ ...device, client_addresses: [] }).length).toBeGreaterThan(0);
  });
  test("cache edits and narrow resets preserve unrelated saved fields", () => {
    const base: DnsManagementConfig = {
      sources: [],
      catalog: null,
      selected_services: [],
      runtime: defaultDnsRuntime(),
    };
    const result = applyDnsOperations(base, [
      { op: "set_upstreams", settings: upstream },
      { op: "set_access", settings: access },
      { op: "set_device_dns", device_id: id, settings: device },
      { op: "set_custom_rules", rules: "||ads.test^" },
      {
        op: "set_answers",
        settings: {
          disable_ipv6: true,
          use_hosts_file: false,
          bogus_nxdomain_ips: ["192.0.2.0/24"],
        },
      },
    ]);
    expect(result.errors).toEqual([]);
    expect(validateDnsRuntime(result.config.runtime)).toEqual([]);
    expect(base.runtime.device_dns).toBeUndefined();
    const form = formOf(result.config.runtime);
    form.maxEntries = "128";
    form.dnssec = true;
    const changed = runtimeOf(form, result.config.runtime);
    expect(changed.upstream_settings).toEqual(upstream);
    expect(changed.access_settings).toEqual(access);
    expect(changed.device_dns?.[id]).toEqual(device);
    expect(changed.custom_rules).toBe("||ads.test^");
    expect(changed.answer_settings?.disable_ipv6).toBe(true);
    expect(changed.cache.dnssec).toBe(true);
    const reset = applyDnsOperations({ ...result.config, runtime: changed }, [
      { op: "reset_upstreams" },
      { op: "reset_access" },
      { op: "reset_device_dns", device_id: id },
      { op: "reset_custom_rules" },
      { op: "reset_answers" },
    ]);
    expect(reset.errors).toEqual([]);
    expect(reset.config.runtime.upstream_settings).toBeUndefined();
    expect(reset.config.runtime.access_settings).toBeUndefined();
    expect(reset.config.runtime.device_dns).toBeUndefined();
    expect(reset.config.runtime.custom_rules).toBeUndefined();
    expect(reset.config.runtime.answer_settings).toBeUndefined();
    expect(reset.config.runtime.cache.dnssec).toBe(true);
  });
});
