import { useState } from "react";
import { Shield } from "lucide-react";
import { Input } from "@vantyr/ui/components/input";
import { Textarea } from "@vantyr/ui/components/textarea";
import { Button } from "@vantyr/ui/components/button";
import type { DnsAccessSettings, DnsDesiredView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import type { DnsEditor } from "./dnsEditor";
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";
const initial = (): DnsAccessSettings => ({
  clients: { allowed_clients: [], blocked_clients: [] },
  rate_limit: { enabled: false, queries_per_second: 50, burst: 100 },
  limit_exemptions: [],
  refuse_any: false,
});
const lines = (text: string) => text.split("\n");
const cleaned = (list: string[]) => list.map((s) => s.trim()).filter(Boolean);
export function DnsAccessCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.access_settings;
  const version = editor.expectedVersion;
  const [draft, setDraft] = useState<{ value: DnsAccessSettings; basis: number } | null>(null);
  const value = draft?.value ?? saved ?? initial();
  const locked = editor.busy || editor.conflict;
  const moved = draft !== null && draft.basis !== version;
  const change = (next: DnsAccessSettings) =>
    setDraft({ value: next, basis: draft?.basis ?? version });
  const save = async () => {
    const settings = {
      ...value,
      clients: {
        allowed_clients: cleaned(value.clients.allowed_clients),
        blocked_clients: cleaned(value.clients.blocked_clients),
      },
      limit_exemptions: cleaned(value.limit_exemptions),
    };
    if (await editor.run([{ op: "set_access", settings }], draft?.basis ?? version)) setDraft(null);
  };
  return (
    <SettingsSection
      title="Access and request limits"
      icon={<Shield />}
      help="Choose which client addresses can use this DNS gateway and prevent a device from sending excessive requests. This does not change which websites a device is allowed to visit."
    >
      <div className="space-y-5 px-5 py-4">
        {saved === undefined && draft === null ? (
          <div className="flex flex-wrap items-center justify-between gap-3">
            <p className="text-sm text-muted-foreground">
              The gateway is using its own access settings.
            </p>
            <Button variant="outline" disabled={locked} onClick={() => change(initial())}>
              Manage access here
            </Button>
          </div>
        ) : (
          <>
            <div className="grid gap-5 md:grid-cols-2">
              <label className="space-y-2 text-sm">
                Allowed clients
                <Textarea
                  disabled={locked}
                  rows={4}
                  placeholder={"192.168.1.0/24\nfd00::/64"}
                  value={value.clients.allowed_clients.join("\n")}
                  onChange={(e) =>
                    change({
                      ...value,
                      clients: { ...value.clients, allowed_clients: lines(e.target.value) },
                    })
                  }
                />
                <span className="block text-xs text-muted-foreground">
                  IP addresses or networks, one per line. Leave empty to allow all clients that can
                  reach the gateway.
                </span>
              </label>
              <label className="space-y-2 text-sm">
                Blocked clients
                <Textarea
                  disabled={locked}
                  rows={4}
                  placeholder="192.168.1.150"
                  value={value.clients.blocked_clients.join("\n")}
                  onChange={(e) =>
                    change({
                      ...value,
                      clients: { ...value.clients, blocked_clients: lines(e.target.value) },
                    })
                  }
                />
                <span className="block text-xs text-muted-foreground">
                  Blocked clients are refused even if they also match the allowed list.
                </span>
              </label>
            </div>
            <div className="space-y-3 border-t border-border pt-4">
              <label className="flex items-center gap-2 text-sm font-medium">
                <input
                  type="checkbox"
                  disabled={locked}
                  checked={value.rate_limit.enabled}
                  onChange={(e) =>
                    change({
                      ...value,
                      rate_limit: { ...value.rate_limit, enabled: e.target.checked },
                    })
                  }
                />
                Limit DNS requests per client address
              </label>
              {value.rate_limit.enabled ? (
                <div className="grid max-w-lg gap-3 sm:grid-cols-2">
                  <label className="space-y-1 text-sm">
                    Requests per second
                    <Input
                      type="number"
                      min={1}
                      max={10000}
                      disabled={locked}
                      value={value.rate_limit.queries_per_second}
                      onChange={(e) =>
                        change({
                          ...value,
                          rate_limit: {
                            ...value.rate_limit,
                            queries_per_second: Number(e.target.value),
                          },
                        })
                      }
                    />
                  </label>
                  <label className="space-y-1 text-sm">
                    Short burst allowance
                    <Input
                      type="number"
                      min={1}
                      max={10000}
                      disabled={locked}
                      value={value.rate_limit.burst}
                      onChange={(e) =>
                        change({
                          ...value,
                          rate_limit: { ...value.rate_limit, burst: Number(e.target.value) },
                        })
                      }
                    />
                  </label>
                </div>
              ) : null}
            </div>
            <details>
              <summary className="cursor-pointer text-sm font-medium">
                Advanced access settings
              </summary>
              <div className="mt-3 space-y-4">
                <label className="block space-y-2 text-sm">
                  Clients exempt from request limits
                  <Textarea
                    disabled={locked}
                    value={value.limit_exemptions.join("\n")}
                    placeholder="192.168.1.1"
                    onChange={(e) => change({ ...value, limit_exemptions: lines(e.target.value) })}
                  />
                  <span className="block text-xs text-muted-foreground">
                    These addresses still follow access rules and filtering policies.
                  </span>
                </label>
                <label className="flex items-center gap-2 text-sm">
                  <input
                    type="checkbox"
                    disabled={locked}
                    checked={value.refuse_any}
                    onChange={(e) => change({ ...value, refuse_any: e.target.checked })}
                  />
                  Refuse upstream ANY queries to reduce amplification
                </label>
              </div>
            </details>
          </>
        )}
      </div>
      <SettingsActionBar
        dirty={draft !== null}
        busy={editor.busy}
        saveDisabled={locked || moved || draft === null}
        warning={moved ? "Settings changed. Discard this draft before saving again." : undefined}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        note="Changes take effect when the gateway applies this version."
        secondary={
          saved ? (
            <ConfirmButton
              label="Use gateway settings"
              title="Restore gateway access settings?"
              body="Stop managing access here and restore the gateway’s own settings."
              confirmLabel="Restore"
              disabled={locked}
              onConfirm={async () => {
                if (await editor.run([{ op: "reset_access" }], version)) setDraft(null);
              }}
            />
          ) : undefined
        }
      />
    </SettingsSection>
  );
}
