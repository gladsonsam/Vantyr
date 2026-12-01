import type { DnsUpstreamGroup } from "@/api/types";
function normalizeAddress(address: string) {
  const value = address.trim();
  if (/^\d+\.\d+\.\d+\.\d+$/.test(value)) return `${value}:53`;
  if (value.includes(":") && !value.startsWith("[") && value.split(":").length > 2)
    return `[${value}]:53`;
  return value;
}
export const normalizeGroup = (group: DnsUpstreamGroup): DnsUpstreamGroup =>
  group.mode === "plain"
    ? { ...group, upstreams: group.upstreams.map(normalizeAddress).filter(Boolean) }
    : group;
