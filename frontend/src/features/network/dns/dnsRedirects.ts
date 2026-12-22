import { validateDnsLocalRecords } from "@/api/dnsManagementValidation";
import type { DnsLocalRecord } from "@/api/types";

/** What a person types to add a redirect. The record type is worked out from `target`. */
export interface RedirectForm {
  name: string;
  target: string;
  ttl: string;
}

export const DEFAULT_REDIRECT_TTL = 60;
export const EMPTY_REDIRECT: RedirectForm = {
  name: "",
  target: "",
  ttl: String(DEFAULT_REDIRECT_TTL),
};

/** A hostname from whatever was pasted: "http://NAS.home/admin" and "nas.home." are both nas.home. */
export function cleanHost(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/^[a-z][a-z0-9+.-]*:\/\//, "")
    .replace(/[/?#].*$/, "")
    .replace(/\.$/, "");
}

export function redirectTarget(record: DnsLocalRecord): string {
  return record.type === "cname" ? record.target.replace(/\.$/, "") : record.addr;
}

export function redirectName(record: DnsLocalRecord): string {
  return record.name.replace(/\.$/, "");
}

export function formOfRedirect(record: DnsLocalRecord): RedirectForm {
  return {
    name: redirectName(record),
    target: redirectTarget(record),
    ttl: String(record.ttl),
  };
}

/** An IPv4 address, an IPv6 address or another name: the target says which record this is. */
export function recordOfForm(form: RedirectForm): DnsLocalRecord {
  const name = `${cleanHost(form.name)}.`;
  const ttl = Number(form.ttl);
  // A bare IPv6 address has colons, which a hostname never does.
  const address = form.target.trim();
  if (/^[0-9a-f:.]*:[0-9a-f:.]*$/i.test(address)) return { type: "aaaa", name, ttl, addr: address };
  const target = cleanHost(form.target);
  if (/^[\d.]+$/.test(target)) return { type: "a", name, ttl, addr: target };
  return { type: "cname", name, ttl, target: `${target}.` };
}

export interface RedirectProblem {
  field: "name" | "target" | "ttl";
  message: string;
}

/** The first thing to fix, in plain words, or null when `next` can be saved. */
export function redirectProblem(
  form: RedirectForm,
  next: DnsLocalRecord[],
  index: number,
): RedirectProblem | null {
  if (!cleanHost(form.name)) return { field: "name", message: "Enter the name people will type." };
  if (!form.target.trim())
    return { field: "target", message: "Enter an IP address or another name." };
  const errors = validateDnsLocalRecords(next);
  const own = errors.filter((e) => e.path.startsWith(`local_records[${index}]`));
  const at = (field: string) => own.find((e) => e.path.endsWith(`.${field}`));
  if (at("name")) return { field: "name", message: at("name")!.message };
  if (at("addr")) return { field: "target", message: "That is not a valid IP address." };
  if (at("target")) return { field: "target", message: at("target")!.message };
  if (at("ttl")) return { field: "ttl", message: "Use a whole number of seconds from 1 to 86400." };
  // Conflicts are reported on whichever record comes second, so look at the whole list.
  const clash = errors[0];
  if (!clash) return null;
  if (clash.message.startsWith("Duplicate"))
    return { field: "name", message: "This redirect already exists." };
  if (clash.message.startsWith("A CNAME"))
    return {
      field: "name",
      message:
        "This name already has a redirect. A name can point to one other name, or to several IP addresses with the same cache time.",
    };
  return { field: "name", message: clash.message };
}
