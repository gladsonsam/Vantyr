import { useRowKeys } from "@/hooks/useRowKeys";
import { useState } from "react";
import { Pencil, Plus, Tag, Trash2, X } from "lucide-react";
import { DNS_LIMITS, validateDnsCatalog, type DnsFieldError } from "@/api/dnsManagementValidation";
import type {
  DnsDesiredView,
  DnsOperation,
  DnsServiceCatalog,
  DnsServiceDefinition,
  DnsServiceDomain,
} from "@/api/types";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { SectionEmpty } from "@/components/common/SectionCard";
import { Switch } from "@/components/common/SettingsSwitch";
import { RowMenu } from "@/features/network/components/RowMenu";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { FormDialog } from "@/features/network/household/FormDialog";
import { Button } from "@vantyr/ui/components/button";
import { DropdownMenuItem } from "@vantyr/ui/components/dropdown-menu";
import { Input } from "@vantyr/ui/components/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { DnsBasisGuard, Field } from "./dnsManagementShared";
import { CUSTOM_DOMAINS_ID } from "./dnsQuickRules";
import { SERVICE_PRESETS } from "./dnsServicePresets";
import { errorAt, slugify, usePinnedBasis, type DnsEditor } from "./dnsEditor";

const DEFAULT_CATALOG_VERSION = "1";

interface ServiceDraft {
  id: string;
  label: string;
  version: string;
  domains: DnsServiceDomain[];
  source: string;
  evidence: string;
  license: string;
}

const EMPTY_SERVICE: ServiceDraft = {
  id: "",
  label: "",
  version: "1",
  domains: [{ type: "suffix", value: "" }],
  source: "",
  evidence: "",
  license: "",
};

function draftOf(svc: DnsServiceDefinition): ServiceDraft {
  return {
    id: svc.id,
    label: svc.label,
    version: svc.version,
    domains: svc.domains.map((d) => ({ ...d })),
    source: svc.source ?? "",
    evidence: svc.evidence ?? "",
    license: svc.license ?? "",
  };
}

function serviceOf(d: ServiceDraft): DnsServiceDefinition {
  const opt = (v: string) => (v.trim() === "" ? null : v.trim());
  return {
    id: d.id.trim(),
    label: d.label.trim(),
    version: d.version.trim(),
    domains: d.domains.map((x) => ({ type: x.type, value: x.value.trim() })),
    source: opt(d.source),
    evidence: opt(d.evidence),
    license: opt(d.license),
  };
}

/** Catalog edits are always an explicit `set_catalog` of the whole catalog (never a snapshot of other config). */
function catalogWith(
  base: DnsServiceCatalog | null,
  mutate: (services: DnsServiceDefinition[]) => DnsServiceDefinition[],
): DnsServiceCatalog {
  return {
    version: base?.version ?? DEFAULT_CATALOG_VERSION,
    services: mutate(base?.services ?? []),
  };
}

function ServiceFormFields({
  draft,
  setDraft,
  errors,
  mode,
}: {
  draft: ServiceDraft;
  setDraft: (next: ServiceDraft) => void;
  errors: DnsFieldError[];
  mode: "add" | "edit";
}) {
  const domainKeys = useRowKeys(draft.domains);
  const set = <K extends keyof ServiceDraft>(key: K, value: ServiceDraft[K]) =>
    setDraft({ ...draft, [key]: value });
  const err = (key: string) => errorAt(errors, `catalog.services[0].${key}`);
  const setDomain = (i: number, next: DnsServiceDomain) =>
    set(
      "domains",
      draft.domains.map((d, j) => (j === i ? next : d)),
    );
  const domainsError = err("domains");
  const setLabel = (value: string) =>
    mode === "add" ? setDraft({ ...draft, label: value, id: slugify(value) }) : set("label", value);
  const nameError =
    draft.label.length > 0
      ? (err("label") ??
        (draft.id === ""
          ? "Use letters or digits in the name."
          : mode === "add"
            ? err("id")
            : null))
      : null;
  return (
    <div className="grid gap-5">
      <Field label="Name" id={`${mode}-svc-label`} error={nameError}>
        <Input
          id={`${mode}-svc-label`}
          autoFocus
          value={draft.label}
          placeholder="Video site"
          onChange={(e) => setLabel(e.target.value)}
        />
      </Field>
      <div className="space-y-2">
        <p className="text-sm font-medium">Websites to block</p>
        {draft.domains.map((d, i) => {
          const msg = d.value.length > 0 ? err(`domains[${i}].value`) : null;
          return (
            <div key={domainKeys[i]} className="space-y-1">
              <div className="flex flex-wrap gap-2 sm:flex-nowrap">
                <Input
                  className="min-w-0 flex-1"
                  aria-label={`Website ${i + 1}`}
                  value={d.value}
                  placeholder="example.com"
                  onChange={(e) => setDomain(i, { type: d.type, value: e.target.value })}
                />
                <Select
                  value={d.type}
                  onValueChange={(v) =>
                    setDomain(i, { type: v as DnsServiceDomain["type"], value: d.value })
                  }
                >
                  <SelectTrigger
                    aria-label={`Website ${i + 1} scope`}
                    className="order-last w-full shrink-0 sm:order-none sm:w-44"
                  >
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="suffix">Include subdomains</SelectItem>
                    <SelectItem value="exact">This name only</SelectItem>
                  </SelectContent>
                </Select>
                {draft.domains.length > 1 ? (
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    aria-label={`Remove website ${i + 1}`}
                    onClick={() =>
                      set(
                        "domains",
                        draft.domains.filter((_, j) => j !== i),
                      )
                    }
                  >
                    <X />
                  </Button>
                ) : null}
              </div>
              {msg ? (
                <p role="alert" className="text-xs text-destructive">
                  {msg}
                </p>
              ) : null}
            </div>
          );
        })}
        {domainsError ? (
          <p role="alert" className="text-xs text-destructive">
            {domainsError}
          </p>
        ) : null}
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={draft.domains.length >= DNS_LIMITS.maxServiceDomains}
          onClick={() => set("domains", [...draft.domains, { type: "suffix", value: "" }])}
        >
          Add another
        </Button>
      </div>
    </div>
  );
}

/** Add a service, or change one. The caller decides when it is open. */
export function ServiceDialog({
  editor,
  desired,
  service,
  onClose,
}: {
  editor: DnsEditor;
  desired: DnsDesiredView | null;
  service?: DnsServiceDefinition;
  onClose: () => void;
}) {
  const initial = service ? draftOf(service) : EMPTY_SERVICE;
  const [draft, setDraft] = useState<ServiceDraft>(initial);
  const { pinned, basis, stale, pin } = usePinnedBasis(desired, editor);
  // Everything below derives from the snapshot the dialog opened with (full set_catalog is built from it).
  const catalog = pinned?.config.catalog ?? null;
  const next = serviceOf(draft);
  const errors = validateDnsCatalog({
    version: catalog?.version ?? DEFAULT_CATALOG_VERSION,
    services: [next],
  });
  if (!service && catalog?.services.some((s) => s.id === next.id)) {
    errors.push({
      path: "catalog.services[0].id",
      message: "A service with this name already exists",
    });
  }
  const full = !service && (catalog?.services.length ?? 0) >= DNS_LIMITS.maxServices;
  const submit = async () => {
    const updated = catalogWith(catalog, (all) =>
      service ? all.map((s) => (s.id === service.id ? next : s)) : [...all, next],
    );
    const result = await editor.submit([{ op: "set_catalog", catalog: updated }], basis);
    return result.changed ? undefined : { notice: "No changes" };
  };

  return (
    <FormDialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={service ? `Edit ${service.label}` : "Add a service"}
      submitLabel={service ? "Save" : "Add service"}
      canSubmit={errors.length === 0 && !stale}
      disabledReason={full ? `At most ${DNS_LIMITS.maxServices} services are allowed.` : undefined}
      onSubmit={submit}
      onReset={() => setDraft(initial)}
    >
      <DnsBasisGuard
        stale={stale}
        onOpen={() => {
          pin();
          setDraft(initial);
        }}
        onReload={editor.reload}
      />
      <ServiceFormFields
        draft={draft}
        setDraft={setDraft}
        errors={errors}
        mode={service ? "edit" : "add"}
      />
    </FormDialog>
  );
}

/** "video.example and 2 more", so the list says what each service covers without opening it. */
function domainSummary({ domains }: DnsServiceDefinition): string {
  const [first, ...rest] = domains;
  if (!first) return "";
  return rest.length ? `${first.value} and ${rest.length} more` : first.value;
}

function ServiceRow({
  service,
  checked,
  editor,
  desired,
  onToggle,
  onRemove,
}: {
  service: DnsServiceDefinition;
  checked: boolean;
  editor: DnsEditor;
  desired: DnsDesiredView;
  onToggle: (checked: boolean) => void;
  onRemove: () => Promise<unknown>;
}) {
  const [open, setOpen] = useState<"edit" | "remove" | null>(null);
  const locked = editor.busy || editor.conflict;
  const close = () => setOpen(null);
  return (
    <div className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 px-5 py-3 text-sm sm:grid-cols-[minmax(0,14rem)_minmax(0,1fr)_auto]">
      <span className="truncate font-medium" title={service.label}>
        {service.label}
      </span>
      <span
        className="truncate text-muted-foreground max-sm:hidden"
        title={service.domains.map((d) => d.value).join("\n")}
      >
        {domainSummary(service)}
      </span>
      <div className="flex items-center gap-1.5">
        <Switch
          aria-label={`Block ${service.label}`}
          checked={checked}
          disabled={locked}
          onCheckedChange={onToggle}
        />
        <RowMenu name={service.label}>
          <DropdownMenuItem onClick={() => setOpen("edit")}>
            <Pencil /> Edit
          </DropdownMenuItem>
          <DropdownMenuItem
            variant="destructive"
            disabled={locked}
            onClick={() => setOpen("remove")}
          >
            <Trash2 /> Remove
          </DropdownMenuItem>
        </RowMenu>
      </div>
      {open === "edit" ? (
        <ServiceDialog editor={editor} desired={desired} service={service} onClose={close} />
      ) : null}
      <ConfirmDeleteDialog
        open={open === "remove"}
        pending={editor.busy}
        title={`Remove ${service.label}?`}
        confirmLabel="Remove"
        onClose={close}
        onConfirm={() => void onRemove().then(close)}
      />
    </div>
  );
}

function CatalogVersionDialog({
  editor,
  desired,
  catalog: latestCatalog,
  onClose,
}: {
  editor: DnsEditor;
  desired: DnsDesiredView | null;
  catalog: DnsServiceCatalog;
  onClose: () => void;
}) {
  const [version, setVersion] = useState(latestCatalog.version);
  const { pinned, basis, stale, pin } = usePinnedBasis(desired, editor);
  // The whole catalog is resubmitted, so it must be the one the dialog opened with.
  const catalog = pinned?.config.catalog ?? latestCatalog;
  const trimmed = version.trim();
  const message =
    validateDnsCatalog({ version: trimmed, services: [] }).find((e) => e.path === "catalog.version")
      ?.message ?? null;
  return (
    <FormDialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title="Catalog version"
      submitLabel="Save"
      canSubmit={message === null && trimmed !== catalog.version && !stale}
      onSubmit={async () => {
        const result = await editor.submit(
          [{ op: "set_catalog", catalog: { version: trimmed, services: catalog.services } }],
          basis,
        );
        return result.changed ? undefined : { notice: "No changes" };
      }}
      onReset={() => setVersion(latestCatalog.version)}
    >
      <DnsBasisGuard
        stale={stale}
        onOpen={() => {
          pin();
          setVersion(latestCatalog.version);
        }}
        onReload={editor.reload}
      />
      <Field label="Version" id="catalog-version" error={message}>
        <Input id="catalog-version" value={version} onChange={(e) => setVersion(e.target.value)} />
      </Field>
    </FormDialog>
  );
}

const PRESET_IDS = new Set(SERVICE_PRESETS.map((item) => item.definition.id));

/** Services the household described itself. The popular ones and the blocked websites have their own switch. */
export function DnsServicesCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const [open, setOpen] = useState<"add" | "version" | null>(null);
  const catalog = desired?.config.catalog ?? null;
  const selected = desired?.config.selected_services ?? [];
  const selectedIds = new Set(selected);
  const version = desired?.config_version ?? 0;
  const services = (catalog?.services ?? []).filter(
    ({ id }) => !PRESET_IDS.has(id) && (id !== CUSTOM_DOMAINS_ID || !selectedIds.has(id)),
  );
  const toggle = (id: string, on: boolean) => {
    const ids = on ? [...new Set([...selected, id])] : selected.filter((x) => x !== id);
    void editor.run([{ op: "select_services", ids }], version);
  };
  const remove = (id: string) => {
    const operations: DnsOperation[] = [
      {
        op: "set_catalog",
        catalog: catalogWith(catalog, (all) => all.filter((s) => s.id !== id)),
      },
    ];
    // A selected definition cannot disappear on its own: unselect it in the same atomic batch.
    if (selectedIds.has(id))
      operations.push({ op: "select_services", ids: selected.filter((x) => x !== id) });
    return editor.run(operations, version);
  };
  return (
    <SettingsSection
      title="Your services"
      action={
        <>
          {catalog ? (
            <RowMenu name="your services">
              <DropdownMenuItem onClick={() => setOpen("version")}>
                <Tag /> Catalog version
              </DropdownMenuItem>
            </RowMenu>
          ) : null}
          <Button variant="outline" size="sm" onClick={() => setOpen("add")}>
            <Plus /> Add service
          </Button>
        </>
      }
    >
      {services.length === 0 || !desired ? (
        <SectionEmpty>None yet</SectionEmpty>
      ) : (
        services.map((service) => (
          <ServiceRow
            key={service.id}
            service={service}
            checked={selectedIds.has(service.id)}
            editor={editor}
            desired={desired}
            onToggle={(on) => toggle(service.id, on)}
            onRemove={() => remove(service.id)}
          />
        ))
      )}
      {open === "add" ? (
        <ServiceDialog editor={editor} desired={desired} onClose={() => setOpen(null)} />
      ) : null}
      {open === "version" && catalog ? (
        <CatalogVersionDialog
          editor={editor}
          desired={desired}
          catalog={catalog}
          onClose={() => setOpen(null)}
        />
      ) : null}
    </SettingsSection>
  );
}
