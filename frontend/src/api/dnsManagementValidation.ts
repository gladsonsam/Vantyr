import type {
  DnsManagementConfig,
  DnsDeviceSettings,
  DnsUpstreamSettings,
  DnsUpstreamGroup,
  DnsAccessSettings,
  DnsLocalRecord,
  DnsRuntimeSettings,
  DnsManagementPatchBody,
  DnsOperation,
  DnsSafeSearchSettings,
  DnsServiceCatalog,
  DnsSourcePatch,
  DnsSubscriptionSource,
} from "@/api/types";

/**
 * Pure client-side mirror of the server's DNS management validation
 * (server/src/network/dns_management_dto.rs). The server stays authoritative; this exists to give
 * field-level messages before a round trip. It never resolves or fetches a URL.
 */

export const DNS_LIMITS = {
  maxSources: 32,
  maxSourceIdLen: 64,
  maxUrlLen: 512,
  maxTextLen: 256,
  maxFieldLen: 200,
  maxDomainLen: 253,
  maxServices: 64,
  maxServiceDomains: 512,
  minIntervalSecs: 300,
  maxIntervalSecs: 604_800,
  minStaleSecs: 3_600,
  maxStaleSecs: 604_800,
  maxConfigBytes: 16 * 1024,
  maxRequestBytes: 32 * 1024,
  defaultIntervalSecs: 86_400,
  defaultMaxStaleSecs: 259_200,
  maxCacheEntries: 65_536,
  defaultCacheEntries: 4_096,
  /** Mirrors the server's MAX_DEVICES / worker config::MAX_DEVICES bound on managed device keys. */
  maxDevices: 256,
  minTtlSecs: 1,
  maxTtlSecs: 86_400,
  defaultSinkholeTtlSecs: 60,
} as const;

/**
 * The server's current runtime defaults (what `reset_runtime_settings` restores). A fresh object
 * each call. It deliberately omits both `safe_search` and `device_safe_search`: reset removes
 * management for the global default and every managed device, it does not invent browser-side
 * baselines, and the first save must keep both fields omitted.
 */
export function defaultDnsRuntime(): DnsRuntimeSettings {
  return {
    cache: {
      enabled: true,
      max_entries: DNS_LIMITS.defaultCacheEntries,
      positive_min_ttl_secs: null,
      positive_max_ttl_secs: null,
      negative_min_ttl_secs: null,
      negative_max_ttl_secs: null,
    },
    deny: { mode: "nxdomain" },
  };
}

/** `path` is a dotted/indexed location, e.g. `operations[0].source.url` or `config.selected_services`. */
export interface DnsFieldError {
  path: string;
  message: string;
}

const ID_RE = /^[A-Za-z0-9_-]+$/;
/** Shape of a device UUID key in the optional managed map. The server parses keys strictly and stays authoritative. */
const UUID_KEY_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const hasControl = (s: string) =>
  [...s].some((ch) => {
    const code = ch.charCodeAt(0);
    return code <= 0x1f || (code >= 0x7f && code <= 0x9f);
  });
const hasWhitespace = (s: string) => /\s/.test(s);
const bytes = (s: string) => new TextEncoder().encode(s).length;

/** Returns a message, or null when valid. */
function validateDnsId(raw: string, what = "id"): string | null {
  if (raw.length === 0 || raw.length > DNS_LIMITS.maxSourceIdLen || !ID_RE.test(raw)) {
    return `${what} must be 1 to 64 characters of letters, digits, "_" or "-"`;
  }
  return null;
}

function validateDnsDomain(raw: string): string | null {
  if (
    raw.length === 0 ||
    raw.length > DNS_LIMITS.maxDomainLen ||
    raw.startsWith(".") ||
    raw.endsWith(".") ||
    raw.includes("*") ||
    hasControl(raw) ||
    hasWhitespace(raw)
  ) {
    return "Enter a hostname without wildcards, spaces or leading/trailing dots (max 253 characters)";
  }
  for (const label of raw.split(".")) {
    if (
      label.length === 0 ||
      label.length > 63 ||
      !/^[A-Za-z0-9-]+$/.test(label) ||
      label.startsWith("-") ||
      label.endsWith("-")
    ) {
      return "Each part of the hostname must be 1 to 63 letters, digits or hyphens, not starting or ending with a hyphen";
    }
  }
  return null;
}

function isPublicIpv4(host: string): boolean {
  const o = host.split(".").map(Number);
  const [a, b, c] = o;
  return !(
    a === 0 ||
    a === 10 ||
    a === 127 ||
    a >= 224 ||
    (a === 169 && b === 254) ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    (a === 100 && b >= 64 && b <= 127) ||
    (a === 192 && b === 0 && c === 0) ||
    (a === 192 && b === 0 && c === 2) ||
    (a === 198 && (b === 18 || b === 19)) ||
    (a === 198 && b === 51 && c === 100) ||
    (a === 203 && b === 0 && c === 113)
  );
}

function isPublicIpv6(host: string): boolean {
  const h = host.toLowerCase();
  if (h === "::" || h === "::1") return false;
  const first = h.split(":")[0] ?? "";
  const seg = first === "" ? 0 : parseInt(first, 16);
  if (Number.isNaN(seg)) return false;
  return !(
    (seg & 0xfe00) === 0xfc00 ||
    (seg & 0xffc0) === 0xfe80 ||
    (seg & 0xff00) === 0xff00 ||
    h.startsWith("2001:db8:")
  );
}

/** Syntax-only URL check mirroring the server (HTTPS, no userinfo/query/fragment, public host). */
function validateDnsSourceUrl(raw: string): string | null {
  if (
    raw.length === 0 ||
    utf8Len(raw) > DNS_LIMITS.maxUrlLen ||
    hasControl(raw) ||
    hasWhitespace(raw)
  ) {
    return "Enter a URL up to 512 bytes with no spaces";
  }
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return "This is not a valid URL";
  }
  if (url.protocol !== "https:") return "Only https:// URLs are allowed";
  if (url.username !== "" || url.password !== "")
    return "A URL with a username or password is not allowed";
  if (raw.includes("?") || raw.includes("#"))
    return "The URL must not include a query string or fragment";
  const host = url.hostname.toLowerCase();
  if (host.startsWith("[")) {
    if (!isPublicIpv6(host.slice(1, -1))) return "The host must be a public address";
  } else if (/^\d+\.\d+\.\d+\.\d+$/.test(host)) {
    if (!isPublicIpv4(host)) return "The host must be a public address";
  } else {
    const domainError = validateDnsDomain(host);
    if (domainError) return "The host is not a valid hostname";
  }
  if (host === "github.com") {
    return "github.com serves an HTML page; use a raw.githubusercontent.com file URL";
  }
  if (host === "raw.githubusercontent.com") {
    const segments = url.pathname.split("/").filter(Boolean);
    if (segments.length < 4)
      return "raw.githubusercontent.com URLs must look like /owner/repo/ref/path";
  }
  return null;
}

function validateDnsInterval(value: number | null | undefined): string | null {
  if (value == null) return null;
  if (
    !Number.isInteger(value) ||
    value < DNS_LIMITS.minIntervalSecs ||
    value > DNS_LIMITS.maxIntervalSecs
  ) {
    return "Refresh interval must be between 300 seconds (5 minutes) and 604800 seconds (7 days)";
  }
  return null;
}

function validateDnsMaxStale(value: number | null | undefined): string | null {
  if (value == null) return null;
  if (
    !Number.isInteger(value) ||
    value < DNS_LIMITS.minStaleSecs ||
    value > DNS_LIMITS.maxStaleSecs
  ) {
    return "Maximum stale time must be between 3600 seconds (1 hour) and 604800 seconds (7 days)";
  }
  return null;
}

/** The server counts bytes (UTF-8), not UTF-16 units, so non-ASCII text can exceed a limit that `.length` accepts. */
const utf8Len = (s: string) => new TextEncoder().encode(s).length;

function validateText(raw: string, what: string, max: number): string | null {
  if (raw.trim().length === 0) return `${what} is required`;
  if (utf8Len(raw) > max) return `${what} must be at most ${max} bytes`;
  if (hasControl(raw)) return `${what} must not contain control characters`;
  return null;
}

function validateOptionalText(raw: string | null | undefined, what: string): string | null {
  if (raw == null) return null;
  if (utf8Len(raw) > DNS_LIMITS.maxFieldLen)
    return `${what} must be at most ${DNS_LIMITS.maxFieldLen} bytes`;
  if (hasControl(raw)) return `${what} must not contain control characters`;
  return null;
}

type Push = (path: string, message: string | null) => void;

function collector(errors: DnsFieldError[]): Push {
  return (path, message) => {
    if (message) errors.push({ path, message });
  };
}

function checkMetadata(push: Push, path: string, m: DnsSubscriptionSource["metadata"]) {
  push(`${path}.title`, validateText(m.title, "Title", DNS_LIMITS.maxTextLen));
  push(`${path}.publisher`, validateText(m.publisher, "Publisher", DNS_LIMITS.maxTextLen));
  push(`${path}.license`, validateText(m.license, "License", DNS_LIMITS.maxTextLen));
}

/** Field-level validation of one subscription source. */
export function validateDnsSource(source: DnsSubscriptionSource, path = "source"): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  const push = collector(errors);
  push(`${path}.id`, validateDnsId(source.id, "List id"));
  push(`${path}.url`, validateDnsSourceUrl(source.url));
  push(`${path}.interval_secs`, validateDnsInterval(source.interval_secs));
  push(`${path}.max_stale_secs`, validateDnsMaxStale(source.max_stale_secs));
  checkMetadata(push, `${path}.metadata`, source.metadata);
  return errors;
}

/** Field-level validation of a service catalog (without selected-service cross checks). */
export function validateDnsCatalog(catalog: DnsServiceCatalog, path = "catalog"): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  const push = collector(errors);
  push(`${path}.version`, validateText(catalog.version, "Catalog version", DNS_LIMITS.maxFieldLen));
  if (catalog.services.length > DNS_LIMITS.maxServices) {
    push(`${path}.services`, `A catalog can have at most ${DNS_LIMITS.maxServices} services`);
  }
  const seen = new Set<string>();
  catalog.services.forEach((svc, i) => {
    const p = `${path}.services[${i}]`;
    push(`${p}.id`, validateDnsId(svc.id, "Service id"));
    push(`${p}.label`, validateText(svc.label, "Label", DNS_LIMITS.maxFieldLen));
    push(`${p}.version`, validateText(svc.version, "Version", DNS_LIMITS.maxFieldLen));
    push(`${p}.source`, validateOptionalText(svc.source, "Source"));
    push(`${p}.evidence`, validateOptionalText(svc.evidence, "Evidence"));
    push(`${p}.license`, validateOptionalText(svc.license, "License"));
    if (svc.domains.length === 0 || svc.domains.length > DNS_LIMITS.maxServiceDomains) {
      push(`${p}.domains`, `A service needs between 1 and ${DNS_LIMITS.maxServiceDomains} domains`);
    }
    svc.domains.forEach((d, j) => {
      if (d.type !== "exact" && d.type !== "suffix") {
        push(`${p}.domains[${j}].type`, "Domain type must be exact or suffix");
      }
      push(`${p}.domains[${j}].value`, validateDnsDomain(d.value));
    });
    if (seen.has(svc.id)) push(`${p}.id`, "Duplicate service id");
    seen.add(svc.id);
  });
  return errors;
}

function ttlBoundError(value: number | null): string | null {
  if (value === null) return null;
  if (!Number.isInteger(value) || value < DNS_LIMITS.minTtlSecs || value > DNS_LIMITS.maxTtlSecs) {
    return `Use whole seconds from ${DNS_LIMITS.minTtlSecs} to ${DNS_LIMITS.maxTtlSecs.toLocaleString("en")}, or leave empty for the default`;
  }
  return null;
}

const IPV4_RE = /^(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)$/;
function isIpv6Literal(raw: string): boolean {
  if (!raw.includes(":") || !/^[0-9A-Fa-f:.]+$/.test(raw)) return false;
  try {
    return new URL(`http://[${raw}]/`).hostname !== "";
  } catch {
    return false;
  }
}

export function validateDnsLocalRecords(
  records: DnsLocalRecord[],
  path = "local_records",
): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  if (records.length > 128) errors.push({ path, message: "At most 128 records are allowed" });
  const seen = new Set<string>();
  const owners = new Map<string, { type: string; ttl: number }>();
  const nameError = (name: string) =>
    !name.endsWith(".") || name.length > 253 || name !== name.toLowerCase()
      ? "Use a lowercase DNS name ending with a dot"
      : validateDnsDomain(name.slice(0, -1));
  records.forEach((r, i) => {
    const p = `${path}[${i}]`;
    const name = nameError(r.name);
    if (name) errors.push({ path: `${p}.name`, message: name });
    if (!Number.isInteger(r.ttl) || r.ttl < 1 || r.ttl > 86400)
      errors.push({ path: `${p}.ttl`, message: "TTL must be whole seconds from 1 to 86400" });
    let value: string;
    if (r.type === "cname") {
      value = r.target;
      const problem = nameError(value);
      if (problem) errors.push({ path: `${p}.target`, message: problem });
    } else {
      value = r.addr;
      if (r.type === "a" ? !IPV4_RE.test(value) : !isIpv6Literal(value))
        errors.push({
          path: `${p}.addr`,
          message: "Enter a valid IP address for this record type",
        });
    }
    const before = owners.get(r.name);
    if (before && (before.type === "cname" || r.type === "cname" || before.ttl !== r.ttl))
      errors.push({
        path: p,
        message: "A CNAME must be the only record for its name; address records must share a TTL",
      });
    owners.set(r.name, { type: r.type, ttl: r.ttl });
    const key = `${r.name}:${r.type}:${value}`;
    if (seen.has(key)) errors.push({ path: p, message: "Duplicate local record" });
    seen.add(key);
  });
  return errors;
}

function ipLiteral(value: string): boolean {
  return IPV4_RE.test(value) || isIpv6Literal(value);
}
export function validateDnsUpstreams(
  settings: DnsUpstreamSettings,
  path = "upstream_settings",
): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  const push = (path: string, message: string) => errors.push({ path, message });
  const group = (value: DnsUpstreamGroup, p: string, allowDefault = false) => {
    if (value.mode === "default") {
      if (!allowDefault) push(p, "Choose at least one DNS server");
      return;
    }
    if (value.upstreams.length < 1 || value.upstreams.length > 8) push(p, "Choose 1–8 DNS servers");
    if (value.mode === "plain") {
      value.upstreams.forEach((address, i) => {
        const match = address.match(/^(?:\[([^\]]+)\]|([^:]+)):(\d+)$/);
        if (
          !match ||
          !ipLiteral(match[1] ?? match[2]) ||
          Number(match[3]) < 1 ||
          Number(match[3]) > 65535
        )
          push(`${p}.upstreams[${i}]`, "Use an IP address and port, such as 192.168.1.1:53");
      });
    } else
      value.upstreams.forEach((server, i) => {
        const q = `${p}.upstreams[${i}]`;
        if (!ipLiteral(server.bootstrap)) push(`${q}.bootstrap`, "Enter the server IP address");
        const name = validateDnsDomain(server.server_name);
        if (name) push(`${q}.server_name`, name);
        if (
          server.port !== null &&
          (!Number.isInteger(server.port) || server.port < 1 || server.port > 65535)
        )
          push(`${q}.port`, "Use a port from 1 to 65535");
        if (
          (server.scheme === "doh" || server.scheme === "h3") &&
          (!server.path.startsWith("/") || server.path.length > 512 || /[?#\s]/.test(server.path))
        )
          push(`${q}.path`, "Use an HTTPS path without a query or fragment");
        if (
          server.ca_pem !== null &&
          (utf8Len(server.ca_pem) > 8192 || !server.ca_pem.includes("-----BEGIN CERTIFICATE-----"))
        )
          push(`${q}.ca_pem`, "Use a PEM certificate up to 8192 bytes");
      });
  };
  group(settings.primary, `${path}.primary`);
  if (settings.fallback) {
    if (settings.primary.mode !== "plain")
      push(`${path}.fallback`, "Fallbacks currently require plain DNS primary servers");
    group(settings.fallback, `${path}.fallback`);
  }
  if (
    !Number.isInteger(settings.concurrency) ||
    settings.concurrency < 1 ||
    settings.concurrency > 8
  )
    push(`${path}.concurrency`, "Use 1–8 concurrent requests");
  if (settings.routes.length > 16) push(`${path}.routes`, "At most 16 domain routes are allowed");
  const domains = new Set<string>();
  settings.routes.forEach((route, i) => {
    const suffix = route.suffix.replace(/\.$/, "").toLowerCase();
    const issue = validateDnsDomain(suffix);
    if (issue) push(`${path}.routes[${i}].suffix`, issue);
    if (domains.has(suffix)) push(`${path}.routes[${i}].suffix`, "Duplicate domain route");
    domains.add(suffix);
    group(route.target, `${path}.routes[${i}].target`, true);
  });
  return errors;
}
export function validDnsClientNetwork(value: string): boolean {
  const parts = value.split("/");
  return (
    parts.length <= 2 &&
    ipLiteral(parts[0]) &&
    (parts.length === 1 ||
      (/^\d+$/.test(parts[1]) && Number(parts[1]) <= (isIpv6Literal(parts[0]) ? 128 : 32)))
  );
}
export function validateDnsAccess(
  settings: DnsAccessSettings,
  path = "access_settings",
): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  const ranges = (values: string[], p: string) => {
    if (values.length > 128)
      errors.push({ path: p, message: "At most 128 client addresses or networks are allowed" });
    values.forEach((value, i) => {
      const valid = validDnsClientNetwork(value);
      if (!valid)
        errors.push({ path: `${p}[${i}]`, message: "Enter an IP address or CIDR network" });
    });
  };
  ranges(settings.clients.allowed_clients, `${path}.clients.allowed_clients`);
  ranges(settings.clients.blocked_clients, `${path}.clients.blocked_clients`);
  ranges(settings.limit_exemptions, `${path}.limit_exemptions`);
  for (const key of ["queries_per_second", "burst"] as const) {
    const value = settings.rate_limit[key];
    if (!Number.isInteger(value) || value < 1 || value > 10000)
      errors.push({
        path: `${path}.rate_limit.${key}`,
        message: "Use a whole number from 1 to 10000",
      });
  }
  return errors;
}

const SAFE_SEARCH_KEYS = ["enabled", "google", "bing", "youtube"] as const;
const SAFE_SEARCH_YOUTUBE = ["off", "moderate", "strict"] as const;
// The server rejects unknown fields on every tagged PatchOperation variant too.
const SET_SAFE_SEARCH_OP_KEYS = ["op", "safe_search"] as const;
const RESET_SAFE_SEARCH_OP_KEYS = ["op"] as const;
const SET_BLOCK_PAGE_OP_KEYS = ["op", "html"] as const;
const RESET_BLOCK_PAGE_OP_KEYS = ["op"] as const;
/** The shared policy's cap on the snippet, in bytes (the server canonicalizes and re-checks it). */
export const BLOCK_PAGE_MAX_BYTES = 4096;
const SET_DEVICE_SAFE_SEARCH_OP_KEYS = ["op", "device_id", "safe_search"] as const;
const RESET_DEVICE_SAFE_SEARCH_OP_KEYS = ["op", "device_id"] as const;

/** The client-checkable part of the block-page policy; the server sanitizes and canonicalizes the rest. */
export function validateBlockPageHtml(html: string): string | null {
  if (html.trim().length === 0) return "The page text is empty";
  if (utf8Len(html) > BLOCK_PAGE_MAX_BYTES) {
    return `The page text is over ${BLOCK_PAGE_MAX_BYTES.toLocaleString("en")} bytes`;
  }
  return null;
}

function unknownFields(value: object, allowed: readonly string[]): string[] {
  const keys = new Set(allowed);
  return Object.keys(value).filter((key) => !keys.has(key));
}

/**
 * Field-level mirror of the server's strict `SafeSearchSettingsDto`: `enabled` is required, the
 * provider switches and YouTube mode are optional with server-side defaults, and nothing else is
 * accepted (no provider addresses, domains or device mappings).
 */
export function validateDnsSafeSearch(
  value: DnsSafeSearchSettings | null | undefined,
  path: string,
): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  const push = collector(errors);
  if (value === null || typeof value !== "object") {
    push(path, "Safe search settings are required");
    return errors;
  }
  const record = value as unknown as Record<string, unknown>;
  const unknown = Object.keys(record).filter(
    (k) => !(SAFE_SEARCH_KEYS as readonly string[]).includes(k),
  );
  if (unknown.length) push(path, `Unknown field: ${unknown.join(", ")}`);
  if (typeof record.enabled !== "boolean") push(`${path}.enabled`, "Enabled is required");
  for (const key of ["google", "bing"] as const) {
    if (record[key] !== undefined && typeof record[key] !== "boolean") {
      push(`${path}.${key}`, "Must be true or false");
    }
  }
  if (
    record.youtube !== undefined &&
    !(SAFE_SEARCH_YOUTUBE as readonly string[]).includes(record.youtube as string)
  ) {
    push(`${path}.youtube`, "Use off, moderate or strict");
  }
  return errors;
}

/**
 * A device target is a UUID already present in this household's inventory. This is a shape check for
 * early feedback only: the server checks membership against inventory on the FINAL desired map and
 * stays authoritative. No address, person or new device is inferred from the key.
 */
function checkDeviceUuid(raw: unknown, path: string, errors: DnsFieldError[]): void {
  if (typeof raw !== "string" || !UUID_KEY_RE.test(raw)) {
    errors.push({
      path,
      message: "Choose an existing device from this household's inventory (a device UUID)",
    });
  }
}

/** The server's `validate_runtime_settings`: cache, blocked response and both optional safe searches. */
export function validateDnsDevice(settings: DnsDeviceSettings, path = "device"): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  if (settings.client_addresses !== null) {
    if (settings.client_addresses.length < 1 || settings.client_addresses.length > 16)
      errors.push({
        path: `${path}.client_addresses`,
        message: "Enter between 1 and 16 addresses or networks.",
      });
    for (const address of settings.client_addresses)
      if (!validDnsClientNetwork(address))
        errors.push({
          path: `${path}.client_addresses`,
          message: `Invalid IP address or network: ${address}`,
        });
  }
  if (settings.upstream_settings)
    errors.push(...validateDnsUpstreams(settings.upstream_settings, `${path}.upstream_settings`));
  if (settings.safe_search)
    errors.push(...validateDnsSafeSearch(settings.safe_search, `${path}.safe_search`));
  return errors;
}

export function validateDnsRuntime(runtime: DnsRuntimeSettings, path = "runtime"): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  const push = collector(errors);
  const { cache, deny, safe_search, device_safe_search } = runtime;
  if (
    runtime.custom_rules !== undefined &&
    (utf8Len(runtime.custom_rules) > 8192 ||
      runtime.custom_rules.split("\n").length > 256 ||
      [...runtime.custom_rules].some((character) => {
        const code = character.charCodeAt(0);
        return (code < 32 && ![9, 10, 13].includes(code)) || (code >= 127 && code <= 159);
      }))
  )
    errors.push({
      path: `${path}.custom_rules`,
      message: "Use at most 8192 bytes and 256 lines of custom rules.",
    });
  if (runtime.answer_settings) {
    const subnet = runtime.answer_settings.edns_client_subnet;
    if (subnet && (!subnet.includes("/") || !validDnsClientNetwork(subnet)))
      errors.push({
        path: `${path}.answer_settings.edns_client_subnet`,
        message: "EDNS client subnet must be an IPv4 or IPv6 CIDR.",
      });
    if (runtime.answer_settings.bogus_nxdomain_ips.length > 64)
      errors.push({
        path: `${path}.answer_settings.bogus_nxdomain_ips`,
        message: "At most 64 bogus-answer addresses or networks are allowed.",
      });
    for (const raw of runtime.answer_settings.bogus_nxdomain_ips)
      if (!validDnsClientNetwork(raw))
        errors.push({
          path: `${path}.answer_settings.bogus_nxdomain_ips`,
          message: `Invalid IP address or network: ${raw}`,
        });
  }
  const deviceEntries = Object.entries(runtime.device_dns ?? {});
  if (deviceEntries.length > 32)
    errors.push({
      path: `${path}.device_dns`,
      message: "At most 32 devices can have DNS overrides.",
    });
  for (const [id, settings] of deviceEntries) {
    checkDeviceUuid(id, `${path}.device_dns.${id}`, errors);
    errors.push(...validateDnsDevice(settings, `${path}.device_dns.${id}`));
  }
  if (safe_search !== undefined) {
    errors.push(...validateDnsSafeSearch(safe_search, `${path}.safe_search`));
  }
  if (runtime.upstream_settings !== undefined)
    errors.push(...validateDnsUpstreams(runtime.upstream_settings, `${path}.upstream_settings`));
  if (runtime.access_settings !== undefined)
    errors.push(...validateDnsAccess(runtime.access_settings, `${path}.access_settings`));
  if (runtime.local_records !== undefined)
    errors.push(...validateDnsLocalRecords(runtime.local_records, `${path}.local_records`));
  if (runtime.block_page_html !== undefined) {
    const message = validateBlockPageHtml(runtime.block_page_html);
    if (message) errors.push({ path: `${path}.block_page_html`, message });
  }
  if (device_safe_search !== undefined) {
    const entries = Object.entries(device_safe_search ?? {});
    if (entries.length > DNS_LIMITS.maxDevices) {
      push(
        `${path}.device_safe_search`,
        `At most ${DNS_LIMITS.maxDevices} managed devices are allowed`,
      );
    }
    for (const [deviceId, policy] of entries) {
      if (!UUID_KEY_RE.test(deviceId)) {
        push(
          `${path}.device_safe_search.${deviceId}.key`,
          "A managed device key must be a device UUID",
        );
      }
      errors.push(...validateDnsSafeSearch(policy, `${path}.device_safe_search.${deviceId}`));
    }
  }
  if (
    !Number.isInteger(cache.max_entries) ||
    cache.max_entries < 0 ||
    cache.max_entries > DNS_LIMITS.maxCacheEntries
  ) {
    push(
      `${path}.cache.max_entries`,
      `Use a whole number of responses from 0 to ${DNS_LIMITS.maxCacheEntries.toLocaleString("en")}`,
    );
  }
  const pairs = [
    ["positive", cache.positive_min_ttl_secs, cache.positive_max_ttl_secs],
    ["negative", cache.negative_min_ttl_secs, cache.negative_max_ttl_secs],
  ] as const;
  for (const [name, min, max] of pairs) {
    push(`${path}.cache.${name}_min_ttl_secs`, ttlBoundError(min));
    push(`${path}.cache.${name}_max_ttl_secs`, ttlBoundError(max));
    if (min !== null && max !== null && min > max) {
      push(`${path}.cache.${name}_min_ttl_secs`, "The shortest time cannot exceed the longest");
    }
  }
  if (deny.mode === "sinkhole") {
    if (
      !Number.isInteger(deny.ttl_secs) ||
      deny.ttl_secs < DNS_LIMITS.minTtlSecs ||
      deny.ttl_secs > DNS_LIMITS.maxTtlSecs
    ) {
      push(
        `${path}.deny.ttl_secs`,
        `Use whole seconds from ${DNS_LIMITS.minTtlSecs} to ${DNS_LIMITS.maxTtlSecs.toLocaleString("en")}`,
      );
    }
    if (deny.ipv4 === null && deny.ipv6 === null) {
      push(`${path}.deny`, "A sinkhole needs at least one IP address");
    }
    if (deny.ipv4 !== null && !IPV4_RE.test(deny.ipv4)) {
      push(`${path}.deny.ipv4`, "Enter an IPv4 address such as 0.0.0.0");
    }
    if (deny.ipv6 !== null && !isIpv6Literal(deny.ipv6)) {
      push(`${path}.deny.ipv6`, "Enter an IPv6 address such as ::");
    }
  }
  return errors;
}

/** Whole-config validation (the server's `validate_config`), including selected ids against the catalog. */
export function validateDnsConfig(config: DnsManagementConfig, path = "config"): DnsFieldError[] {
  const errors: DnsFieldError[] = validateDnsRuntime(config.runtime, `${path}.runtime`);
  const push = collector(errors);
  if (config.sources.length > DNS_LIMITS.maxSources) {
    push(`${path}.sources`, `At most ${DNS_LIMITS.maxSources} lists are allowed`);
  }
  const ids = new Set<string>();
  config.sources.forEach((s, i) => {
    errors.push(...validateDnsSource(s, `${path}.sources[${i}]`));
    if (ids.has(s.id)) push(`${path}.sources[${i}].id`, "Duplicate list id");
    ids.add(s.id);
  });
  errors.push(
    ...validateDnsSelectedServices(
      config.selected_services,
      config.catalog,
      `${path}.selected_services`,
    ),
  );
  if (config.catalog) errors.push(...validateDnsCatalog(config.catalog, `${path}.catalog`));
  return errors;
}

/** Selected service ids must be unique, well formed and exist in the catalog (no catalog = none allowed). */
function validateDnsSelectedServices(
  ids: string[],
  catalog: DnsServiceCatalog | null | undefined,
  path = "ids",
): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  if (ids.length > DNS_LIMITS.maxServices) {
    errors.push({ path, message: `At most ${DNS_LIMITS.maxServices} services can be selected` });
  }
  if (!catalog) {
    if (ids.length > 0)
      errors.push({ path, message: "Selecting services requires a service catalog" });
    return errors;
  }
  const known = new Set(catalog.services.map((s) => s.id));
  const seen = new Set<string>();
  ids.forEach((id, i) => {
    const idError = validateDnsId(id, "Service id");
    if (idError) errors.push({ path: `${path}[${i}]`, message: idError });
    if (seen.has(id)) errors.push({ path: `${path}[${i}]`, message: "Duplicate selected service" });
    seen.add(id);
    if (!known.has(id))
      errors.push({ path: `${path}[${i}]`, message: "This service is not in the catalog" });
  });
  return errors;
}

const patchKeys = [
  "url",
  "format",
  "enabled",
  "interval_secs",
  "max_stale_secs",
  "metadata",
] as const;

/**
 * Applies operations to `base` in order, the way the server does (pure; never mutates `base`).
 * `errors` holds operation-level problems (unknown/duplicate list ids, and the final config's
 * validation); `config` is the result when it could be computed.
 */
export function applyDnsOperations(
  base: DnsManagementConfig | null | undefined,
  operations: DnsOperation[],
): { config: DnsManagementConfig; errors: DnsFieldError[] } {
  const errors: DnsFieldError[] = [];
  const config: DnsManagementConfig = structuredClone(
    base ?? { sources: [], catalog: null, selected_services: [], runtime: defaultDnsRuntime() },
  );
  operations.forEach((op, i) => {
    const p = `operations[${i}]`;
    switch (op.op) {
      case "add_list":
        if (config.sources.some((s) => s.id === op.source.id)) {
          errors.push({ path: `${p}.source.id`, message: "A list with this id already exists" });
        } else {
          config.sources.push(structuredClone(op.source));
        }
        break;
      case "remove_list": {
        const idx = config.sources.findIndex((s) => s.id === op.id);
        if (idx < 0) errors.push({ path: `${p}.id`, message: "No list with this id" });
        else config.sources.splice(idx, 1);
        break;
      }
      case "set_list": {
        const target = config.sources.find((s) => s.id === op.id);
        if (!target) {
          errors.push({ path: `${p}.id`, message: "No list with this id" });
          break;
        }
        for (const key of patchKeys) {
          if (!(key in op.patch)) continue;
          const value = (op.patch as Record<string, unknown>)[key];
          if (value === undefined) continue;
          if (value === null && key !== "interval_secs" && key !== "max_stale_secs") {
            errors.push({ path: `${p}.patch.${key}`, message: "This field cannot be cleared" });
            continue;
          }
          (target as unknown as Record<string, unknown>)[key] = structuredClone(value);
        }
        break;
      }
      case "set_catalog":
        config.catalog = structuredClone(op.catalog);
        break;
      case "select_services":
        config.selected_services = [...op.ids];
        break;
      case "set_runtime_settings":
        // Whole replacement: the caller must carry saved `safe_search` and `device_safe_search`
        // unchanged, or that management is dropped from the new config version.
        config.runtime = structuredClone(op.runtime);
        break;
      case "reset_runtime_settings":
        // Deliberate whole reset: cache/deny defaults plus managed SafeSearch for the global default
        // and every managed device are cleared. The gateway restores its own local baselines.
        config.runtime = defaultDnsRuntime();
        break;
      case "set_safe_search":
        // Narrow operation: only runtime.safe_search changes; cache, deny, the per-device map,
        // lists and catalog stay as they are.
        config.runtime.safe_search = structuredClone(op.safe_search);
        break;
      case "reset_safe_search":
        // Narrow unmanagement: omit only the global field. The per-device map and every other field
        // stay as they are; no local baseline is invented here.
        delete config.runtime.safe_search;
        break;
      case "set_answers":
        config.runtime.answer_settings = structuredClone(op.settings);
        break;
      case "reset_answers":
        delete config.runtime.answer_settings;
        break;
      case "set_custom_rules":
        config.runtime.custom_rules = op.rules;
        break;
      case "reset_custom_rules":
        delete config.runtime.custom_rules;
        break;
      case "set_device_dns":
        config.runtime.device_dns = {
          ...config.runtime.device_dns,
          [op.device_id]: structuredClone(op.settings),
        };
        break;
      case "reset_device_dns": {
        const entries = { ...config.runtime.device_dns };
        delete entries[op.device_id];
        if (Object.keys(entries).length) config.runtime.device_dns = entries;
        else delete config.runtime.device_dns;
        break;
      }
      case "set_access":
        config.runtime.access_settings = structuredClone(op.settings);
        break;
      case "reset_access":
        delete config.runtime.access_settings;
        break;
      case "set_upstreams":
        config.runtime.upstream_settings = structuredClone(op.settings);
        break;
      case "reset_upstreams":
        delete config.runtime.upstream_settings;
        break;
      case "set_local_records":
        config.runtime.local_records = structuredClone(op.records);
        break;
      case "reset_local_records":
        delete config.runtime.local_records;
        break;
      case "set_block_page_html":
        // Narrow write: only this field. The server stores its canonical form, so this is only the
        // client's estimate for the size check.
        config.runtime.block_page_html = op.html;
        break;
      case "reset_block_page_html":
        delete config.runtime.block_page_html;
        break;
      case "set_device_safe_search": {
        // Narrow write: clone the CURRENT map and replace only this device's whole policy. The global
        // policy, cache, deny, lists, catalog and every other device entry survive verbatim.
        const map = { ...(config.runtime.device_safe_search ?? {}) };
        map[op.device_id] = structuredClone(op.safe_search);
        config.runtime.device_safe_search = map;
        break;
      }
      case "reset_device_safe_search": {
        // Narrow unmanagement: clone the CURRENT map and remove only this key. An empty map is deleted
        // so canonical serialization omits the field. The server checks only the remaining keys, so a
        // stale/deleted inventory target can be removed; no new device is fabricated for it.
        const map = { ...(config.runtime.device_safe_search ?? {}) };
        delete map[op.device_id];
        if (Object.keys(map).length === 0) delete config.runtime.device_safe_search;
        else config.runtime.device_safe_search = map;
        break;
      }
    }
  });
  config.sources.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  if (config.catalog)
    config.catalog.services.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  config.selected_services = [...new Set(config.selected_services)].sort();
  return { config, errors };
}

function validatePatch(patch: DnsSourcePatch, path: string): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  const push = collector(errors);
  const keys = Object.keys(patch);
  const unknown = keys.filter((k) => !(patchKeys as readonly string[]).includes(k));
  if (unknown.length) push(path, `Unknown field: ${unknown.join(", ")}`);
  if (patch.url !== undefined) push(`${path}.url`, validateDnsSourceUrl(patch.url));
  if (patch.format !== undefined && patch.format !== "hosts" && patch.format !== "abp") {
    push(`${path}.format`, "Format must be hosts or abp");
  }
  push(`${path}.interval_secs`, validateDnsInterval(patch.interval_secs));
  push(`${path}.max_stale_secs`, validateDnsMaxStale(patch.max_stale_secs));
  if (patch.metadata) checkMetadata(push, `${path}.metadata`, patch.metadata);
  return errors;
}

/**
 * Validates an operation list against the current config (null = nothing saved yet): per-operation
 * field rules, the config after applying them (counts, duplicates, selected ids exist in the
 * catalog), the 16 KiB config estimate and the 32 KiB request cap. Empty result means valid.
 */
export function validateDnsOperations(
  operations: DnsOperation[],
  current?: DnsManagementConfig | null,
  expectedConfigVersion = current ? 1 : 0,
): DnsFieldError[] {
  const errors: DnsFieldError[] = [];
  if (operations.length === 0) {
    return [{ path: "operations", message: "Add at least one change" }];
  }
  operations.forEach((op, i) => {
    const p = `operations[${i}]`;
    switch (op.op) {
      case "add_list":
        errors.push(...validateDnsSource(op.source, `${p}.source`));
        break;
      case "remove_list": {
        const m = validateDnsId(op.id);
        if (m) errors.push({ path: `${p}.id`, message: m });
        break;
      }
      case "set_list": {
        const m = validateDnsId(op.id);
        if (m) errors.push({ path: `${p}.id`, message: m });
        errors.push(...validatePatch(op.patch, `${p}.patch`));
        break;
      }
      case "set_catalog":
        errors.push(...validateDnsCatalog(op.catalog, `${p}.catalog`));
        break;
      case "select_services":
        break; // checked against the resulting catalog below
      case "set_runtime_settings":
        errors.push(...validateDnsRuntime(op.runtime, `${p}.runtime`));
        break;
      case "reset_runtime_settings":
        break;
      case "set_safe_search": {
        const unknown = unknownFields(op, SET_SAFE_SEARCH_OP_KEYS);
        if (unknown.length) {
          errors.push({ path: p, message: `Unknown field: ${unknown.join(", ")}` });
        }
        errors.push(...validateDnsSafeSearch(op.safe_search, `${p}.safe_search`));
        break;
      }
      case "reset_safe_search": {
        const unknown = unknownFields(op, RESET_SAFE_SEARCH_OP_KEYS);
        if (unknown.length) {
          errors.push({ path: p, message: `Unknown field: ${unknown.join(", ")}` });
        }
        break;
      }
      case "set_device_dns":
        checkDeviceUuid(op.device_id, `${p}.device_id`, errors);
        errors.push(...validateDnsDevice(op.settings, `${p}.settings`));
        break;
      case "reset_device_dns":
        checkDeviceUuid(op.device_id, `${p}.device_id`, errors);
        break;
      case "set_answers":
      case "reset_answers":
      case "set_custom_rules":
      case "reset_custom_rules":
      case "set_access":
      case "reset_access":
      case "set_upstreams":
      case "reset_upstreams":
      case "set_local_records":
      case "reset_local_records":
        break;
      case "set_block_page_html": {
        const unknown = unknownFields(op, SET_BLOCK_PAGE_OP_KEYS);
        if (unknown.length) {
          errors.push({ path: p, message: `Unknown field: ${unknown.join(", ")}` });
        }
        const message = validateBlockPageHtml(op.html);
        if (message) errors.push({ path: `${p}.html`, message });
        break;
      }
      case "reset_block_page_html": {
        const unknown = unknownFields(op, RESET_BLOCK_PAGE_OP_KEYS);
        if (unknown.length) {
          errors.push({ path: p, message: `Unknown field: ${unknown.join(", ")}` });
        }
        break;
      }
      case "set_device_safe_search": {
        const unknown = unknownFields(op, SET_DEVICE_SAFE_SEARCH_OP_KEYS);
        if (unknown.length) {
          errors.push({ path: p, message: `Unknown field: ${unknown.join(", ")}` });
        }
        checkDeviceUuid(op.device_id, `${p}.device_id`, errors);
        errors.push(...validateDnsSafeSearch(op.safe_search, `${p}.safe_search`));
        break;
      }
      case "reset_device_safe_search": {
        const unknown = unknownFields(op, RESET_DEVICE_SAFE_SEARCH_OP_KEYS);
        if (unknown.length) {
          errors.push({ path: p, message: `Unknown field: ${unknown.join(", ")}` });
        }
        checkDeviceUuid(op.device_id, `${p}.device_id`, errors);
        break;
      }
    }
  });
  const applied = applyDnsOperations(current, operations);
  errors.push(...applied.errors);
  // Whole-config rules, skipping per-field repeats already reported on the operation inputs.
  const seen = new Set(errors.map((e) => `${e.path}|${e.message}`));
  const cfg: DnsFieldError[] = [];
  if (applied.config.sources.length > DNS_LIMITS.maxSources) {
    cfg.push({ path: "operations", message: `At most ${DNS_LIMITS.maxSources} lists are allowed` });
  }
  if (Object.keys(applied.config.runtime.device_safe_search ?? {}).length > DNS_LIMITS.maxDevices) {
    cfg.push({
      path: "operations",
      message: `At most ${DNS_LIMITS.maxDevices} managed devices are allowed`,
    });
  }
  const selectOps = operations
    .map((op, i) => (op.op === "select_services" ? i : -1))
    .filter((i) => i >= 0);
  const lastSelect = selectOps[selectOps.length - 1];
  for (const e of validateDnsSelectedServices(
    applied.config.selected_services,
    applied.config.catalog,
    "selected_services",
  )) {
    cfg.push({
      path: lastSelect !== undefined ? `operations[${lastSelect}].ids` : e.path,
      message: e.message,
    });
  }
  for (const e of cfg) if (!seen.has(`${e.path}|${e.message}`)) errors.push(e);

  if (errors.length === 0) {
    // `runtime` is the whole applied object, so a saved optional `safe_search` is counted here;
    // JSON.stringify omits it when absent, matching the server's canonical serialization.
    const configBytes = bytes(
      JSON.stringify({
        sources: applied.config.sources.map((s) => ({
          ...s,
          interval_secs: s.interval_secs ?? null,
          max_stale_secs: s.max_stale_secs ?? null,
        })),
        catalog: applied.config.catalog,
        selected_services: applied.config.selected_services,
        runtime: applied.config.runtime,
      }),
    );
    if (configBytes > DNS_LIMITS.maxConfigBytes) {
      errors.push({
        path: "operations",
        message: "The resulting configuration is larger than 16 KiB",
      });
    }
    const body: DnsManagementPatchBody = {
      expected_config_version: expectedConfigVersion,
      operations,
    };
    if (bytes(JSON.stringify(body)) > DNS_LIMITS.maxRequestBytes) {
      errors.push({ path: "operations", message: "The request is larger than 32 KiB" });
    }
  }
  return errors;
}
