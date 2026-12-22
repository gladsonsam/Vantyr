import { useState } from "react";
import { HugeiconsIcon } from "@hugeicons/react";
import { Pencil } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import type { DnsDesiredView, DnsOperation, DnsServiceDefinition } from "@/api/types";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { cn } from "@/lib/utils";
import type { DnsEditor } from "./dnsEditor";
import { ServiceDialog } from "./DnsServicesCard";
import { SERVICE_PRESETS, type ServicePreset } from "./dnsServicePresets";

/**
 * Popular services you can block with one switch. Turning one on saves an ordinary catalog definition
 * (once) and selects it, in a single change; turning it off only unselects it, so the definition and
 * any domains added to it are kept. A definition that is already there is never overwritten.
 */
export function DnsServicePresets({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const [editing, setEditing] = useState<DnsServiceDefinition | null>(null);
  const catalog = desired?.config.catalog ?? null;
  const selected = desired?.config.selected_services ?? [];
  const existing = new Map((catalog?.services ?? []).map((s) => [s.id, s]));
  const locked = editor.busy || editor.conflict;

  const toggle = (item: ServicePreset, on: boolean) => {
    const id = item.definition.id;
    const ids = on ? [...new Set([...selected, id])] : selected.filter((x) => x !== id);
    const operations: DnsOperation[] = [];
    if (on && !existing.has(id)) {
      operations.push({
        op: "set_catalog",
        catalog: {
          version: catalog?.version ?? "1",
          services: [...(catalog?.services ?? []), item.definition],
        },
      });
    }
    operations.push({ op: "select_services", ids });
    void editor.run(operations, desired?.config_version ?? 0);
  };

  return (
    <SettingsSection
      title="Popular services"
      help="Blocks each service’s main website. An app can still work through other domains; edit a service to add them."
      bodyClassName="grid gap-x-6 divide-y-0 p-2 sm:grid-cols-2 xl:grid-cols-3"
    >
      {SERVICE_PRESETS.map((item) => (
        <PresetSwitch
          key={item.definition.id}
          item={item}
          blocked={selected.includes(item.definition.id)}
          locked={locked}
          own={existing.get(item.definition.id)}
          onToggle={(on) => toggle(item, on)}
          onEdit={setEditing}
        />
      ))}
      {editing ? (
        <ServiceDialog
          editor={editor}
          desired={desired}
          service={editing}
          onClose={() => setEditing(null)}
        />
      ) : null}
    </SettingsSection>
  );
}

function PresetSwitch({
  item,
  blocked,
  locked,
  own,
  onToggle,
  onEdit,
}: {
  item: ServicePreset;
  blocked: boolean;
  locked: boolean;
  /** The saved definition, once the service has been switched on. */
  own: DnsServiceDefinition | undefined;
  onToggle: (on: boolean) => void;
  onEdit: (service: DnsServiceDefinition) => void;
}) {
  const label = own?.label ?? item.definition.label;
  const id = `service-${item.definition.id}`;
  return (
    <div className="flex h-12 items-center gap-2 rounded-lg px-3 hover:bg-muted/30">
      <label htmlFor={id} className="flex min-w-0 flex-1 cursor-pointer items-center gap-3">
        <HugeiconsIcon
          icon={item.icon}
          className={cn("size-5 shrink-0", blocked ? "text-primary" : "text-muted-foreground")}
          aria-hidden="true"
        />
        <span className="truncate text-sm font-medium">{label}</span>
      </label>
      {own ? (
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={`Edit ${label}`}
          title="Edit"
          onClick={() => onEdit(own)}
        >
          <Pencil />
        </Button>
      ) : null}
      <Switch
        id={id}
        aria-label={`Block ${label}`}
        checked={blocked}
        disabled={locked}
        onCheckedChange={onToggle}
      />
    </div>
  );
}
