import { useRowKeys } from "@/hooks/useRowKeys";
import { normalizeGroup } from "./dnsUpstreamForm";
import { useState } from "react";
import { Globe, Plus, Trash2 } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Textarea } from "@vantyr/ui/components/textarea";
import type {
  DnsDesiredView,
  DnsEncryptedUpstream,
  DnsUpstreamGroup,
  DnsUpstreamSettings,
} from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";
import type { DnsEditor } from "./dnsEditor";

const selectClass = "h-9 rounded-md border border-input bg-background px-3 text-sm";
const empty = (): DnsUpstreamSettings => ({
  primary: { mode: "plain", upstreams: [] },
  fallback: null,
  routes: [],
  strategy: "query_statistics",
  concurrency: 2,
});
const quad9 = (): DnsUpstreamGroup => ({
  mode: "encrypted",
  upstreams: ["9.9.9.9", "149.112.112.112"].map((bootstrap) => ({
    scheme: "doh",
    bootstrap,
    port: 443,
    server_name: "dns.quad9.net",
    path: "/dns-query",
    ca_pem: null,
  })),
});
export function GroupEditor({
  value,
  onChange,
  disabled,
  label,
  allowDefault = false,
}: {
  value: DnsUpstreamGroup;
  onChange: (group: DnsUpstreamGroup) => void;
  disabled: boolean;
  label: string;
  allowDefault?: boolean;
}) {
  const encrypted = value.mode === "encrypted" ? value.upstreams : [];
  const upstreamKeys = useRowKeys(encrypted);
  const update = (index: number, server: DnsEncryptedUpstream) =>
    onChange({ mode: "encrypted", upstreams: encrypted.map((s, i) => (i === index ? server : s)) });
  return (
    <fieldset disabled={disabled} className="space-y-3">
      <legend className="mb-2 text-sm font-medium">{label}</legend>
      <label className="flex flex-wrap items-center gap-3 text-sm">
        Connection
        <select
          aria-label={`${label} connection`}
          className={selectClass}
          value={value.mode}
          onChange={(e) =>
            onChange(
              e.target.value === "default"
                ? { mode: "default" }
                : e.target.value === "plain"
                  ? { mode: "plain", upstreams: [] }
                  : {
                      mode: "encrypted",
                      upstreams: [
                        {
                          scheme: "doh",
                          bootstrap: "",
                          port: 443,
                          server_name: "",
                          path: "/dns-query",
                          ca_pem: null,
                        },
                      ],
                    },
            )
          }
        >
          {allowDefault ? <option value="default">Same as default servers</option> : null}
          <option value="plain">Plain DNS</option>
          <option value="encrypted">Encrypted DNS</option>
        </select>
      </label>
      {value.mode === "plain" ? (
        <div className="space-y-1.5">
          <Textarea
            aria-label={`${label} addresses`}
            rows={3}
            placeholder={"192.168.1.1\n9.9.9.9:53"}
            value={value.upstreams.join("\n")}
            onChange={(e) => onChange({ mode: "plain", upstreams: e.target.value.split("\n") })}
          />
          <p className="text-xs text-muted-foreground">
            One IP address per line. Add a port only when it is different from 53.
          </p>
        </div>
      ) : null}
      {value.mode === "encrypted"
        ? encrypted.map((server, index) => (
            <div
              key={upstreamKeys[index]}
              className="space-y-3 rounded-lg border border-border p-3"
            >
              <div className="grid gap-3 sm:grid-cols-3">
                <label className="space-y-1 text-sm">
                  Protocol
                  <select
                    className={`${selectClass} w-full`}
                    value={server.scheme}
                    onChange={(e) => {
                      const scheme = e.target.value as "doh" | "dot" | "doq" | "h3";
                      const base = {
                        bootstrap: server.bootstrap,
                        server_name: server.server_name,
                        ca_pem: server.ca_pem,
                        port: scheme === "doh" || scheme === "h3" ? 443 : 853,
                      };
                      update(
                        index,
                        scheme === "doh" || scheme === "h3"
                          ? { ...base, scheme, path: "/dns-query" }
                          : { ...base, scheme },
                      );
                    }}
                  >
                    <option value="doh">HTTPS (DoH)</option>
                    <option value="dot">TLS (DoT)</option>
                    <option value="doq">QUIC (DoQ)</option>
                    <option value="h3">HTTPS over HTTP/3</option>
                  </select>
                </label>
                <label className="space-y-1 text-sm">
                  Server hostname
                  <Input
                    value={server.server_name}
                    placeholder="dns.quad9.net"
                    onChange={(e) => update(index, { ...server, server_name: e.target.value })}
                  />
                </label>
                <label className="space-y-1 text-sm">
                  Server IP address
                  <Input
                    value={server.bootstrap}
                    placeholder="9.9.9.9"
                    onChange={(e) => update(index, { ...server, bootstrap: e.target.value })}
                  />
                </label>
              </div>
              <details>
                <summary className="cursor-pointer text-sm text-muted-foreground">
                  Connection options
                </summary>
                <div className="mt-3 grid gap-3 sm:grid-cols-2">
                  <label className="text-sm">
                    Port
                    <Input
                      type="number"
                      min={1}
                      max={65535}
                      value={server.port ?? ""}
                      onChange={(e) =>
                        update(index, {
                          ...server,
                          port: e.target.value ? Number(e.target.value) : null,
                        })
                      }
                    />
                  </label>
                  {server.scheme === "doh" || server.scheme === "h3" ? (
                    <label className="text-sm">
                      HTTPS path
                      <Input
                        value={server.path}
                        onChange={(e) => update(index, { ...server, path: e.target.value })}
                      />
                    </label>
                  ) : null}
                  <label className="space-y-1 text-sm sm:col-span-2">
                    Custom CA certificate (optional)
                    <Textarea
                      rows={3}
                      value={server.ca_pem ?? ""}
                      placeholder="Leave empty to use trusted public certificates"
                      onChange={(e) => update(index, { ...server, ca_pem: e.target.value || null })}
                    />
                  </label>
                </div>
              </details>
              <Button
                variant="ghost"
                size="sm"
                onClick={() =>
                  onChange({
                    mode: "encrypted",
                    upstreams: encrypted.filter((_, i) => i !== index),
                  })
                }
              >
                <Trash2 />
                Remove server
              </Button>
            </div>
          ))
        : null}
      {value.mode === "encrypted" ? (
        <Button
          variant="outline"
          size="sm"
          disabled={encrypted.length >= 8}
          onClick={() =>
            onChange({
              mode: "encrypted",
              upstreams: [
                ...encrypted,
                {
                  scheme: "doh",
                  bootstrap: "",
                  port: 443,
                  server_name: "",
                  path: "/dns-query",
                  ca_pem: null,
                },
              ],
            })
          }
        >
          <Plus />
          Add server
        </Button>
      ) : null}
    </fieldset>
  );
}

export function DnsUpstreamsCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.upstream_settings;
  const [draft, setDraft] = useState<{ settings: DnsUpstreamSettings; basis: number } | null>(null);
  const value = draft?.settings ?? saved ?? empty();
  const routeKeys = useRowKeys(value.routes);
  const version = editor.expectedVersion;
  const locked = editor.busy || editor.conflict;
  const moved = draft !== null && draft.basis !== version;
  const change = (settings: DnsUpstreamSettings) =>
    setDraft({ settings, basis: draft?.basis ?? version });
  const save = async () => {
    const settings = {
      ...value,
      primary: normalizeGroup(value.primary),
      fallback: value.fallback ? normalizeGroup(value.fallback) : null,
      routes: value.routes.map((r) => ({
        ...r,
        suffix: r.suffix.trim().toLowerCase().replace(/\.$/, ""),
        target: normalizeGroup(r.target),
      })),
    };
    if (await editor.run([{ op: "set_upstreams", settings }], draft?.basis ?? version))
      setDraft(null);
  };
  return (
    <SettingsSection
      title="DNS servers"
      icon={<Globe />}
      help="These servers answer names that are not answered locally or blocked by your rules. Encrypted DNS protects the connection between your gateway and its DNS servers."
    >
      <div className="space-y-5 px-5 py-4">
        <p className="text-sm text-muted-foreground">
          {saved
            ? "Your saved DNS servers are shown below. The Overview shows whether the gateway has applied them."
            : "The gateway is using its own DNS configuration. Choose a provider or enter your servers to manage them here."}
        </p>
        <div className="flex flex-wrap gap-2">
          <Button
            variant="outline"
            disabled={locked}
            onClick={() => change({ ...value, primary: quad9(), fallback: null })}
          >
            Quad9 · encrypted
          </Button>
          <Button
            variant="outline"
            disabled={locked}
            onClick={() =>
              change({ ...value, primary: { mode: "plain", upstreams: [""] }, fallback: null })
            }
          >
            Custom servers
          </Button>
        </div>
        {saved || draft ? (
          <GroupEditor
            label="Default DNS servers"
            value={value.primary}
            disabled={locked}
            onChange={(primary) =>
              change({
                ...value,
                primary,
                fallback: primary.mode === "plain" ? value.fallback : null,
              })
            }
          />
        ) : null}
        <details className="border-t border-border pt-4">
          <summary className="cursor-pointer text-sm font-medium">Advanced</summary>
          <div className="mt-4 space-y-5">
            <label className="flex flex-wrap items-center gap-3 text-sm">
              Server selection
              <select
                className={selectClass}
                disabled={locked}
                value={value.strategy}
                onChange={(e) =>
                  change({ ...value, strategy: e.target.value as DnsUpstreamSettings["strategy"] })
                }
              >
                <option value="query_statistics">Automatic</option>
                <option value="user_provided_order">In the listed order</option>
                <option value="round_robin">Rotate between servers</option>
              </select>
            </label>
            <label className="flex flex-wrap items-center gap-3 text-sm">
              Concurrent requests
              <Input
                className="w-24"
                type="number"
                min={1}
                max={8}
                disabled={locked}
                value={value.concurrency}
                onChange={(e) => change({ ...value, concurrency: Number(e.target.value) })}
              />
            </label>
            {value.primary.mode === "plain" ? (
              <div className="space-y-3">
                <label className="flex items-center gap-2 text-sm">
                  <input
                    type="checkbox"
                    disabled={locked}
                    checked={value.fallback !== null}
                    onChange={(e) =>
                      change({
                        ...value,
                        fallback: e.target.checked ? { mode: "plain", upstreams: [] } : null,
                      })
                    }
                  />
                  Use fallback servers when the primary servers cannot be reached
                </label>
                {value.fallback ? (
                  <GroupEditor
                    label="Fallback servers"
                    value={value.fallback}
                    disabled={locked}
                    onChange={(fallback) => change({ ...value, fallback })}
                  />
                ) : null}
              </div>
            ) : (
              <p className="text-xs text-muted-foreground">
                Fallbacks are currently available for plain DNS connections.
              </p>
            )}
            <section className="space-y-3">
              <h4 className="text-sm font-medium">Different servers for specific domains</h4>
              <p className="text-xs text-muted-foreground">
                A domain route also covers its subdomains. Use this for internal names or a private
                resolver.
              </p>
              {value.routes.map((route, index) => (
                <div
                  key={routeKeys[index]}
                  className="space-y-3 rounded-lg border border-border p-3"
                >
                  <label className="text-sm">
                    Domain
                    <Input
                      disabled={locked}
                      value={route.suffix}
                      placeholder="home.arpa"
                      onChange={(e) =>
                        change({
                          ...value,
                          routes: value.routes.map((r, i) =>
                            i === index ? { ...r, suffix: e.target.value } : r,
                          ),
                        })
                      }
                    />
                  </label>
                  <GroupEditor
                    label={`Route ${index + 1} servers`}
                    value={route.target}
                    disabled={locked}
                    allowDefault
                    onChange={(target) =>
                      change({
                        ...value,
                        routes: value.routes.map((r, i) => (i === index ? { ...r, target } : r)),
                      })
                    }
                  />
                  <Button
                    variant="ghost"
                    disabled={locked}
                    onClick={() =>
                      change({ ...value, routes: value.routes.filter((_, i) => i !== index) })
                    }
                  >
                    Remove domain route
                  </Button>
                </div>
              ))}
              <Button
                variant="outline"
                size="sm"
                disabled={locked || value.routes.length >= 16}
                onClick={() =>
                  change({
                    ...value,
                    routes: [
                      ...value.routes,
                      { suffix: "", target: { mode: "plain", upstreams: [] } },
                    ],
                  })
                }
              >
                Add domain route
              </Button>
            </section>
          </div>
        </details>
      </div>
      <SettingsActionBar
        dirty={draft !== null}
        busy={editor.busy}
        saveDisabled={locked || moved || draft === null}
        warning={moved ? "Settings changed. Discard this draft before saving again." : undefined}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        note="Saved settings are applied by the gateway. Existing local settings can be restored."
        secondary={
          saved ? (
            <ConfirmButton
              label="Use gateway settings"
              title="Restore gateway DNS servers?"
              body="Stop managing DNS servers here and restore the gateway’s own configuration."
              confirmLabel="Restore"
              disabled={locked}
              onConfirm={async () => {
                if (await editor.run([{ op: "reset_upstreams" }], version)) setDraft(null);
              }}
            />
          ) : undefined
        }
      />
    </SettingsSection>
  );
}
