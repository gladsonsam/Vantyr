import { HugeiconsIcon } from "@hugeicons/react";
import { Sparkles } from "lucide-react";
import type { DnsDesiredView, DnsOperation } from "@/api/types";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import type { DnsEditor } from "./dnsEditor";
import { SERVICE_PRESETS, type ServicePreset } from "./dnsServicePresets";

/**
 * Popular services you can block with one switch. Turning one on saves an ordinary catalog definition
 * (once) and selects it, in a single change; turning it off only unselects it, so the definition stays
 * in "Your services" to edit or reuse. Blocking works on domain names only: an app that uses other
 * domains, its own DNS or a VPN can still get through.
 */
export function DnsServicePresets({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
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
      icon={<Sparkles />}
      help="Blocks each service's main website and its subdomains with one switch. These are suggestions from Vantyr, not verified or complete: apps and other domains may still work, and blocking by DNS cannot see which app is asking. You can add more domains under Your services."
    >
      <div className="grid gap-2 p-4 sm:grid-cols-2 xl:grid-cols-3">
        {SERVICE_PRESETS.map((item) => {
          const blocked = selected.includes(item.definition.id);
          // The same id may already be your own definition; it is used as it is and never overwritten.
          const own = existing.get(item.definition.id);
          const yours =
            own !== undefined &&
            (own.label !== item.definition.label ||
              JSON.stringify(own.domains) !== JSON.stringify(item.definition.domains));
          return (
            <label
              key={item.definition.id}
              className="flex cursor-pointer items-center justify-between gap-3 rounded-lg border border-border/70 px-4 py-3 transition-colors hover:bg-muted/40 has-[:checked]:border-primary/50 has-[:checked]:bg-primary/5"
            >
              <span className="flex min-w-0 items-center gap-3">
                <HugeiconsIcon
                  icon={item.icon}
                  className="size-5 shrink-0 text-muted-foreground"
                  aria-hidden="true"
                />
                <span className="min-w-0">
                  <span className="block truncate text-sm font-medium">
                    {item.definition.label}
                  </span>
                  <span className="block text-xs text-muted-foreground">
                    {yours ? "Using your own definition. " : ""}
                    {blocked ? "Block requested" : "Not selected"}
                  </span>
                </span>
              </span>
              <Switch
                aria-label={`Block ${item.definition.label}`}
                checked={blocked}
                disabled={locked}
                onCheckedChange={(on) => toggle(item, on)}
              />
            </label>
          );
        })}
      </div>
    </SettingsSection>
  );
}
