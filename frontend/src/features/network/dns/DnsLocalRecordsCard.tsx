import { useRowKeys } from "@/hooks/useRowKeys";
import { Link } from "react-router-dom";
import { useState } from "react";
import { Tags } from "lucide-react";
import { Input } from "@vantyr/ui/components/input";
import { Button } from "@vantyr/ui/components/button";
import type { DnsDesiredView, DnsLocalRecord } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import type { DnsEditor } from "./dnsEditor";
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";

const absolute = (name: string) => `${name.trim().toLowerCase().replace(/\.$/, "")}.`;
export function DnsLocalRecordsCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.local_records;
  const version = editor.expectedVersion;
  const [draft, setDraft] = useState<{ records: DnsLocalRecord[]; basis: number } | null>(null);
  const records = draft?.records ?? saved ?? [];
  const recordKeys = useRowKeys(records);
  const locked = editor.busy || editor.conflict;
  const moved = draft !== null && draft.basis !== version;
  const change = (next: DnsLocalRecord[]) =>
    setDraft({ records: next, basis: draft?.basis ?? version });
  const update = (index: number, value: DnsLocalRecord) =>
    change(records.map((r, i) => (i === index ? value : r)));
  const save = async () => {
    const normalized = records.map((r) =>
      r.type === "cname"
        ? { ...r, name: absolute(r.name), target: absolute(r.target) }
        : { ...r, name: absolute(r.name), addr: r.addr.trim() },
    );
    if (
      await editor.run([{ op: "set_local_records", records: normalized }], draft?.basis ?? version)
    )
      setDraft(null);
  };
  return (
    <SettingsSection
      title="Local DNS records"
      icon={<Tags />}
      help="Map an exact name to an IPv4 address, IPv6 address or another hostname. Records apply only to devices using this gateway and remain subject to network policy."
    >
      <div className="space-y-3 px-5 py-4">
        <p className="text-sm text-muted-foreground">
          {saved === undefined
            ? "Records are currently controlled by the gateway configuration. Saving here takes over its rewrite list."
            : "These saved records replace the gateway’s rewrite list. Check gateway delivery status to see whether they have been applied."}
        </p>
        <Link to="/network/dns" className="text-sm underline">
          View gateway delivery and applied status
        </Link>
        {records.length === 0 ? (
          <p className="text-sm text-muted-foreground">No managed records.</p>
        ) : null}
        {records.map((record, index) => (
          <div
            key={recordKeys[index]}
            className="grid gap-2 rounded-lg border border-border p-3 sm:grid-cols-5"
          >
            <label className="text-sm">
              Name
              <Input
                aria-label={`Record ${index + 1} name`}
                value={record.name}
                disabled={locked}
                placeholder="printer.home.arpa"
                onChange={(e) => update(index, { ...record, name: e.target.value })}
              />
            </label>
            <label className="text-sm">
              Type
              <select
                className="h-9 w-full rounded-md border border-input bg-background px-2"
                aria-label={`Record ${index + 1} type`}
                value={record.type}
                disabled={locked}
                onChange={(e) =>
                  update(
                    index,
                    e.target.value === "cname"
                      ? { type: "cname", name: record.name, ttl: record.ttl, target: "" }
                      : {
                          type: e.target.value as "a" | "aaaa",
                          name: record.name,
                          ttl: record.ttl,
                          addr: "",
                        },
                  )
                }
              >
                <option value="a">A (IPv4)</option>
                <option value="aaaa">AAAA (IPv6)</option>
                <option value="cname">CNAME</option>
              </select>
            </label>
            <label className="text-sm">
              {record.type === "cname" ? "Target hostname" : "Address"}
              <Input
                aria-label={`Record ${index + 1} value`}
                value={record.type === "cname" ? record.target : record.addr}
                disabled={locked}
                onChange={(e) =>
                  update(
                    index,
                    record.type === "cname"
                      ? { ...record, target: e.target.value }
                      : { ...record, addr: e.target.value },
                  )
                }
              />
            </label>
            <label className="text-sm">
              TTL (seconds)
              <Input
                aria-label={`Record ${index + 1} TTL`}
                type="number"
                min={1}
                max={86400}
                value={record.ttl}
                disabled={locked}
                onChange={(e) => update(index, { ...record, ttl: Number(e.target.value) })}
              />
            </label>
            <Button
              variant="outline"
              className="self-end"
              disabled={locked}
              onClick={() => change(records.filter((_, i) => i !== index))}
            >
              Remove
            </Button>
          </div>
        ))}
        <Button
          variant="outline"
          disabled={locked || records.length >= 128}
          onClick={() => change([...records, { type: "a", name: "", ttl: 60, addr: "" }])}
        >
          Add record
        </Button>
      </div>
      <SettingsActionBar
        dirty={draft !== null}
        busy={editor.busy}
        warning={
          moved ? "Settings changed. Discard this draft and reload before saving." : undefined
        }
        saveDisabled={locked || moved || draft === null}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        note="Up to 128 records. Changes are saved before the gateway applies them."
        secondary={
          saved !== undefined ? (
            <ConfirmButton
              label="Use gateway records"
              title="Restore gateway records?"
              body="Stop managing records here and restore the gateway’s own configured rewrite list."
              confirmLabel="Restore"
              disabled={locked}
              onConfirm={async () => {
                if (await editor.run([{ op: "reset_local_records" }], version)) setDraft(null);
              }}
            />
          ) : undefined
        }
      />
    </SettingsSection>
  );
}
