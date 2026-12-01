import { DNS_LIMITS } from "@/api/dnsManagementValidation";
import type { DnsRuntimeSettings } from "@/api/types";

export type DenyMode = "nxdomain" | "refused" | "sinkhole";

/** Text and flags exactly as typed; turned into the wire object only on save. */
export interface RuntimeForm {
  cacheEnabled: boolean;
  dnssec: boolean;
  maxEntries: string;
  positiveMin: string;
  positiveMax: string;
  negativeMin: string;
  negativeMax: string;
  mode: DenyMode;
  ipv4: string;
  ipv6: string;
  denyTtl: string;
}

const text = (value: number | null) => (value === null ? "" : String(value));

export function formOf(runtime: DnsRuntimeSettings): RuntimeForm {
  const { cache, deny } = runtime;
  return {
    cacheEnabled: cache.enabled,
    dnssec: cache.dnssec ?? false,
    maxEntries: String(cache.max_entries),
    positiveMin: text(cache.positive_min_ttl_secs),
    positiveMax: text(cache.positive_max_ttl_secs),
    negativeMin: text(cache.negative_min_ttl_secs),
    negativeMax: text(cache.negative_max_ttl_secs),
    mode: deny.mode,
    ipv4: deny.mode === "sinkhole" ? (deny.ipv4 ?? "") : "",
    ipv6: deny.mode === "sinkhole" ? (deny.ipv6 ?? "") : "",
    denyTtl: String(deny.mode === "sinkhole" ? deny.ttl_secs : DNS_LIMITS.defaultSinkholeTtlSecs),
  };
}

/** A whole number, or NaN, which validation then reports (never silently rounded or defaulted). */
const whole = (raw: string) => (/^\d+$/.test(raw.trim()) ? Number(raw.trim()) : Number.NaN);
const optionalWhole = (raw: string) => (raw.trim() === "" ? null : whole(raw));
const optionalText = (raw: string) => (raw.trim() === "" ? null : raw.trim());

/**
 * The whole runtime object to send. The saved runtime is carried through unchanged, then ONLY the
 * cache and blocked-answer fields are replaced from the form. Every other current contract field
 * survives without a carry list: an explicit global off stays off, an omitted one stays omitted, and
 * the optional per-device map is kept as saved. Omit `savedRuntime` only before anything is saved.
 * Not necessarily valid: run `validateDnsRuntime` before saving.
 */
export function runtimeOf(
  form: RuntimeForm,
  savedRuntime?: DnsRuntimeSettings,
): DnsRuntimeSettings {
  return {
    ...savedRuntime,
    cache: {
      ...(form.dnssec || savedRuntime?.cache.dnssec !== undefined ? { dnssec: form.dnssec } : {}),
      enabled: form.cacheEnabled,
      max_entries: whole(form.maxEntries),
      positive_min_ttl_secs: optionalWhole(form.positiveMin),
      positive_max_ttl_secs: optionalWhole(form.positiveMax),
      negative_min_ttl_secs: optionalWhole(form.negativeMin),
      negative_max_ttl_secs: optionalWhole(form.negativeMax),
    },
    deny:
      form.mode === "sinkhole"
        ? {
            mode: "sinkhole",
            ipv4: optionalText(form.ipv4),
            ipv6: optionalText(form.ipv6),
            ttl_secs: whole(form.denyTtl),
          }
        : { mode: form.mode },
  };
}

export function sameForm(a: RuntimeForm, b: RuntimeForm): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}
