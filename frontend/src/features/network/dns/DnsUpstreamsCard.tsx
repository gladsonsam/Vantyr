import { useState } from "react";
import { Plus, ShieldCheck, SlidersHorizontal, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { DropdownMenuItem } from "@vantyr/ui/components/dropdown-menu";
import { Input } from "@vantyr/ui/components/input";
import { Textarea } from "@vantyr/ui/components/textarea";
import type {
  DnsDesiredView,
  DnsEncryptedUpstream,
  DnsUpstreamGroup,
  DnsUpstreamSettings,
} from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import { useRowKeys } from "@/hooks/useRowKeys";
import type { DnsEditor } from "./dnsEditor";
import { normalizeGroup } from "./dnsUpstreamForm";
import {
  Choice,
  GatewayOwnedCard,
  MoreRows,
  NumberInput,
  SettingRow,
  SwitchRow,
} from "./SettingRow";
import { DRAFT_STALE, ResetMenu, SettingsActionBar } from "./SettingsActionBar";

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
const newServer = (): DnsEncryptedUpstream => ({
  scheme: "doh",
  bootstrap: "",
  port: 443,
  server_name: "",
  path: "/dns-query",
  ca_pem: null,
});

const CONNECTIONS = [
  { value: "plain", label: "Plain DNS" },
  { value: "encrypted", label: "Encrypted DNS" },
] as const;
const WITH_DEFAULT = [{ value: "default", label: "Default servers" }, ...CONNECTIONS] as const;

const SCHEMES = [
  { value: "doh", label: "HTTPS" },
  { value: "dot", label: "TLS" },
  { value: "doq", label: "QUIC" },
  { value: "h3", label: "HTTP/3" },
] as const;

const STRATEGIES: { value: DnsUpstreamSettings["strategy"]; label: string }[] = [
  { value: "query_statistics", label: "Automatic" },
  { value: "user_provided_order", label: "In the listed order" },
  { value: "round_robin", label: "Take turns" },
];

function groupOf(mode: DnsUpstreamGroup["mode"]): DnsUpstreamGroup {
  if (mode === "default") return { mode };
  if (mode === "plain") return { mode, upstreams: [] };
  return { mode, upstreams: [newServer()] };
}

/** How to connect on the left, the servers on the right. */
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
  /** Names the group for screen readers. */
  label: string;
  allowDefault?: boolean;
}) {
  return (
    <fieldset
      disabled={disabled}
      aria-label={label}
      className="grid items-start gap-3 md:grid-cols-[11rem_minmax(0,1fr)]"
    >
      <Choice<DnsUpstreamGroup["mode"]>
        label={`${label} connection`}
        value={value.mode}
        disabled={disabled}
        options={allowDefault ? WITH_DEFAULT : CONNECTIONS}
        onChange={(mode) => onChange(groupOf(mode))}
      />
      {value.mode === "plain" ? (
        <Textarea
          aria-label={`${label} addresses, one per line`}
          placeholder={"192.168.1.1\n9.9.9.9"}
          value={value.upstreams.join("\n")}
          onChange={(e) => onChange({ mode: "plain", upstreams: e.target.value.split("\n") })}
        />
      ) : null}
      {value.mode === "encrypted" ? (
        <EncryptedServers
          servers={value.upstreams}
          disabled={disabled}
          onChange={(upstreams) => onChange({ mode: "encrypted", upstreams })}
        />
      ) : null}
    </fieldset>
  );
}

function EncryptedServers({
  servers,
  disabled,
  onChange,
}: {
  servers: DnsEncryptedUpstream[];
  disabled: boolean;
  onChange: (servers: DnsEncryptedUpstream[]) => void;
}) {
  const keys = useRowKeys(servers);
  return (
    <div className="space-y-3">
      {servers.map((server, index) => (
        <ServerFields
          key={keys[index]}
          server={server}
          number={index + 1}
          disabled={disabled}
          onChange={(next) => onChange(servers.map((s, i) => (i === index ? next : s)))}
          onRemove={() => onChange(servers.filter((_, i) => i !== index))}
        />
      ))}
      <Button
        type="button"
        variant="ghost"
        size="sm"
        disabled={disabled || servers.length >= 8}
        onClick={() => onChange([...servers, newServer()])}
      >
        <Plus /> Add server
      </Button>
    </div>
  );
}

function withScheme(
  server: DnsEncryptedUpstream,
  scheme: DnsEncryptedUpstream["scheme"],
): DnsEncryptedUpstream {
  const { bootstrap, server_name, ca_pem } = server;
  const base = { bootstrap, server_name, ca_pem };
  return scheme === "doh" || scheme === "h3"
    ? { ...base, scheme, port: 443, path: "/dns-query" }
    : { ...base, scheme, port: 853 };
}

function ServerFields({
  server,
  number,
  disabled,
  onChange,
  onRemove,
}: {
  server: DnsEncryptedUpstream;
  number: number;
  disabled: boolean;
  onChange: (next: DnsEncryptedUpstream) => void;
  onRemove: () => void;
}) {
  const [more, setMore] = useState(false);
  const name = `Server ${number}`;
  return (
    <div className="space-y-2">
      <div className="grid grid-cols-[minmax(0,1fr)_auto_auto] gap-2 sm:grid-cols-[6.5rem_minmax(0,1.4fr)_minmax(0,1fr)_auto_auto]">
        <Choice<DnsEncryptedUpstream["scheme"]>
          label={`${name} protocol`}
          className="max-sm:col-span-3"
          value={server.scheme}
          disabled={disabled}
          options={SCHEMES}
          onChange={(scheme) => onChange(withScheme(server, scheme))}
        />
        <Input
          aria-label={`${name} hostname`}
          className="max-sm:col-span-3"
          placeholder="dns.quad9.net"
          value={server.server_name}
          onChange={(e) => onChange({ ...server, server_name: e.target.value })}
        />
        <Input
          aria-label={`${name} IP address`}
          className="tabular-nums"
          placeholder="9.9.9.9"
          value={server.bootstrap}
          onChange={(e) => onChange({ ...server, bootstrap: e.target.value })}
        />
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label={`${name} connection options`}
          title="Connection options"
          aria-expanded={more}
          onClick={() => setMore(!more)}
        >
          <SlidersHorizontal />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label={`Remove server ${number}`}
          title="Remove"
          onClick={onRemove}
        >
          <X />
        </Button>
      </div>
      {more ? <ServerOptions server={server} onChange={onChange} /> : null}
    </div>
  );
}

function ServerOptions({
  server,
  onChange,
}: {
  server: DnsEncryptedUpstream;
  onChange: (next: DnsEncryptedUpstream) => void;
}) {
  return (
    <div className="grid gap-3 pb-2 sm:grid-cols-2">
      <label className="space-y-1.5 text-sm">
        Port
        <Input
          type="number"
          min={1}
          max={65535}
          value={server.port ?? ""}
          onChange={(e) =>
            onChange({ ...server, port: e.target.value ? Number(e.target.value) : null })
          }
        />
      </label>
      {server.scheme === "doh" || server.scheme === "h3" ? (
        <label className="space-y-1.5 text-sm">
          Path
          <Input
            value={server.path}
            onChange={(e) => onChange({ ...server, path: e.target.value })}
          />
        </label>
      ) : null}
      <label className="space-y-1.5 text-sm sm:col-span-2">
        CA certificate
        <Textarea
          value={server.ca_pem ?? ""}
          placeholder="Only for a private certificate"
          onChange={(e) => onChange({ ...server, ca_pem: e.target.value || null })}
        />
      </label>
    </div>
  );
}

const TITLE = "DNS servers";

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
  const version = editor.expectedVersion;
  const locked = editor.busy || editor.conflict;
  const moved = draft !== null && draft.basis !== version;
  const change = (patch: Partial<DnsUpstreamSettings>) =>
    setDraft({ settings: { ...value, ...patch }, basis: draft?.basis ?? version });
  const pickQuad9 = () => change({ primary: quad9(), fallback: null });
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

  if (!saved && !draft)
    return (
      <GatewayOwnedCard
        title={TITLE}
        action={
          <>
            <Button size="sm" variant="outline" disabled={locked} onClick={pickQuad9}>
              Use Quad9
            </Button>
            <Button size="sm" variant="outline" disabled={locked} onClick={() => change({})}>
              Customise
            </Button>
          </>
        }
      />
    );
  return (
    <SettingsSection
      title={TITLE}
      action={
        saved ? (
          <ResetMenu
            name={TITLE}
            label="Use gateway settings"
            title="Use the gateway’s own DNS servers?"
            confirmLabel="Use gateway settings"
            disabled={locked}
            onConfirm={async () => {
              if (await editor.run([{ op: "reset_upstreams" }], version)) setDraft(null);
            }}
          >
            <DropdownMenuItem disabled={locked} onClick={pickQuad9}>
              <ShieldCheck /> Use Quad9, encrypted
            </DropdownMenuItem>
          </ResetMenu>
        ) : null
      }
    >
      <div className="px-5 py-4">
        <GroupEditor
          label="Default DNS servers"
          value={value.primary}
          disabled={locked}
          onChange={(primary) =>
            change({ primary, fallback: primary.mode === "plain" ? value.fallback : null })
          }
        />
      </div>
      <AdvancedRows value={value} locked={locked} change={change} />
      <SettingsActionBar
        dirty={draft !== null}
        busy={editor.busy}
        saveDisabled={locked || moved || draft === null}
        warning={moved ? DRAFT_STALE : undefined}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
      />
    </SettingsSection>
  );
}

function AdvancedRows({
  value,
  locked,
  change,
}: {
  value: DnsUpstreamSettings;
  locked: boolean;
  change: (patch: Partial<DnsUpstreamSettings>) => void;
}) {
  return (
    <MoreRows title="Advanced">
      <SettingRow label="Which server to ask">
        <Choice
          label="Which server to ask"
          className="md:w-56"
          value={value.strategy}
          options={STRATEGIES}
          disabled={locked}
          onChange={(strategy) => change({ strategy })}
        />
      </SettingRow>
      <SettingRow label="Servers asked at once">
        <NumberInput
          label="Servers asked at once"
          disabled={locked}
          value={String(value.concurrency)}
          onChange={(raw) => change({ concurrency: Number(raw.replace(/\D/g, "")) })}
        />
      </SettingRow>
      {/* Only plain DNS can fall back to other servers. */}
      {value.primary.mode === "plain" ? (
        <SwitchRow
          label="Fallback servers"
          disabled={locked}
          checked={value.fallback !== null}
          onChange={(on) => change({ fallback: on ? { mode: "plain", upstreams: [] } : null })}
        />
      ) : null}
      {value.fallback ? (
        <div className="px-5 py-4">
          <GroupEditor
            label="Fallback servers"
            value={value.fallback}
            disabled={locked}
            onChange={(fallback) => change({ fallback })}
          />
        </div>
      ) : null}
      <DomainRoutes
        routes={value.routes}
        locked={locked}
        onChange={(routes) => change({ routes })}
      />
    </MoreRows>
  );
}

type Route = DnsUpstreamSettings["routes"][number];

function DomainRoutes({
  routes,
  locked,
  onChange,
}: {
  routes: Route[];
  locked: boolean;
  onChange: (routes: Route[]) => void;
}) {
  const keys = useRowKeys(routes);
  const update = (index: number, patch: Partial<Route>) =>
    onChange(routes.map((route, i) => (i === index ? { ...route, ...patch } : route)));
  return (
    <>
      <SettingsRow
        layout="switch"
        label="Other servers for some domains"
        help="For internal names or a private resolver. Subdomains are included."
      >
        <Button
          variant="outline"
          size="sm"
          disabled={locked || routes.length >= 16}
          onClick={() =>
            onChange([...routes, { suffix: "", target: { mode: "plain", upstreams: [] } }])
          }
        >
          <Plus /> Add domain
        </Button>
      </SettingsRow>
      {routes.map((route, index) => (
        <div key={keys[index]} className="space-y-3 px-5 py-4">
          <div className="flex gap-2">
            <Input
              aria-label={`Domain ${index + 1}`}
              disabled={locked}
              value={route.suffix}
              placeholder="home.arpa"
              onChange={(e) => update(index, { suffix: e.target.value })}
            />
            <Button
              variant="ghost"
              size="icon"
              aria-label={`Remove domain ${index + 1}`}
              title="Remove"
              disabled={locked}
              onClick={() => onChange(routes.filter((_, i) => i !== index))}
            >
              <X />
            </Button>
          </div>
          <GroupEditor
            label={`Servers for ${route.suffix || `domain ${index + 1}`}`}
            value={route.target}
            disabled={locked}
            allowDefault
            onChange={(target) => update(index, { target })}
          />
        </div>
      ))}
    </>
  );
}
