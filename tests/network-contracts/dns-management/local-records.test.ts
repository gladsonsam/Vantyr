import { describe, expect, test } from "bun:test";
import {
  applyDnsOperations,
  validateDnsLocalRecords,
} from "../../../frontend/src/api/dnsManagementValidation";
import type { DnsManagementConfig } from "../../../frontend/src/api/types/dnsManagement";
const records = [
  { type: "a" as const, name: "printer.home.arpa.", ttl: 60, addr: "192.168.1.25" },
  { type: "aaaa" as const, name: "printer.home.arpa.", ttl: 60, addr: "fd00::25" },
  { type: "cname" as const, name: "alias.home.arpa.", ttl: 60, target: "printer.home.arpa." },
];
describe("managed DNS records", () => {
  test("validates address families, absolute names, TTLs and owner conflicts", () => {
    expect(validateDnsLocalRecords(records)).toEqual([]);
    for (const invalid of [
      [{ ...records[0], addr: "fd00::1" }],
      [{ ...records[0], name: "printer.home.arpa" }],
      [{ ...records[0], ttl: 0 }],
      [records[0], records[0]],
      [records[0], { ...records[2], name: records[0].name }],
    ])
      expect(validateDnsLocalRecords(invalid).length).toBeGreaterThan(0);
  });
  test("narrow writes preserve other desired settings and distinguish empty from reset", () => {
    const base: DnsManagementConfig = {
      sources: [],
      catalog: null,
      selected_services: [],
      runtime: {
        cache: {
          enabled: false,
          max_entries: 128,
          positive_min_ttl_secs: null,
          positive_max_ttl_secs: null,
          negative_min_ttl_secs: null,
          negative_max_ttl_secs: null,
        },
        deny: { mode: "refused" },
        safe_search: { enabled: true, google: true, bing: false, youtube: "off" },
      },
    };
    const saved = applyDnsOperations(base, [{ op: "set_local_records", records }]);
    expect(saved.errors).toEqual([]);
    expect(saved.config.runtime.local_records).toEqual(records);
    expect(saved.config.runtime.cache).toEqual(base.runtime.cache);
    expect(saved.config.runtime.safe_search).toEqual(base.runtime.safe_search);
    const cleared = applyDnsOperations(saved.config, [{ op: "set_local_records", records: [] }]);
    expect(cleared.config.runtime.local_records).toEqual([]);
    const reset = applyDnsOperations(saved.config, [{ op: "reset_local_records" }]);
    expect(reset.config.runtime.local_records).toBeUndefined();
    expect(reset.config.runtime.deny).toEqual(base.runtime.deny);
    expect(base.runtime.local_records).toBeUndefined();
  });
});
