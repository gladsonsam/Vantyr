import { useId, useState, type ReactNode } from "react";
import { Plus } from "lucide-react";
import { Link } from "react-router-dom";
import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import { Button } from "@vantyr/ui/components/button";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import {
  networkAlerts,
  type AlertCategory,
  type AlertCondition,
  type NetworkAlertSettings,
} from "@/api/endpoints/networkAlerts";
import type { NetworkDevice } from "@/api/types/network";
import { FormDialog } from "@/features/network/household/FormDialog";

const ALL = "all";
type Watch = "website" | "category";

/** "https://Example.com" typed as a name: just the host, or null when it is anything more. */
function hostOf(text: string): string | null {
  const value = `https://${text.trim()}`;
  if (!URL.canParse(value)) return null;
  const url = new URL(value);
  const extra = [url.username, url.password, url.search, url.hash, url.port].some(Boolean);
  return extra || url.pathname !== "/" || !url.hostname ? null : url.hostname.toLowerCase();
}

type Categories = UseQueryResult<{ classifier_enabled: boolean; categories: AlertCategory[] }>;

/** Watch a website, or a category of blocked websites, on one device or all of them. */
export function AddAlertDialog({
  home,
  devices,
  full,
  canNotify,
  onAdd,
}: {
  home: string;
  devices: NetworkDevice[];
  /** The household already has as many alerts as the server allows. */
  full: boolean;
  canNotify: boolean;
  onAdd: (
    body: NetworkAlertSettings,
    permission?: Promise<NotificationPermission>,
  ) => Promise<unknown>;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [watch, setWatch] = useState<Watch>("website");
  const [domain, setDomain] = useState("");
  const [category, setCategory] = useState("");
  const [device, setDevice] = useState(ALL);
  const [notify, setNotify] = useState(false);
  const categories = useQuery({
    queryKey: ["network-alerts", home, "categories"],
    queryFn: () => networkAlerts.categories(home),
    enabled: open,
  });
  const chosen = categories.data?.classifier_enabled
    ? categories.data.categories.find((row) => row.key === category && row.enabled)
    : undefined;

  const settings = (name: string, condition: AlertCondition): NetworkAlertSettings => ({
    family: "network",
    name,
    enabled: true,
    scope: device === ALL ? { kind: "household" } : { kind: "device", device_id: device },
    condition,
    cooldown_secs: 300,
    recipient_binding_ids: [],
  });
  const body = (): NetworkAlertSettings => {
    if (watch === "category") {
      if (!chosen) throw new Error("Choose a category.");
      return settings(`${chosen.label} blocked`, {
        kind: "blocked_category",
        category_key: chosen.key,
      });
    }
    const host = hostOf(domain);
    if (!host) throw new Error("Enter a website name, such as example.com.");
    return settings(host, { kind: "domain", host, mode: "suffix" });
  };

  return (
    <>
      <Button size="sm" onClick={() => setOpen(true)}>
        <Plus /> Add alert
      </Button>
      <FormDialog
        title="Add an alert"
        submitLabel="Add"
        open={open}
        onOpenChange={setOpen}
        canSubmit={watch === "category" ? Boolean(chosen) : domain.trim() !== ""}
        disabledReason={full ? "You have as many alerts as fit. Delete one first." : undefined}
        onReset={() => {
          setDomain("");
          setCategory("");
          setNotify(false);
        }}
        onSubmit={async () => {
          const next = body();
          // Browsers only ask while handling the click, so this comes before anything is awaited.
          await onAdd(next, notify ? Notification.requestPermission() : undefined);
        }}
      >
        <Field id={`${id}-watch`} label="Watch">
          <Select value={watch} onValueChange={(v) => setWatch((v as Watch | null) ?? "website")}>
            <SelectTrigger id={`${id}-watch`} className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="website">A website</SelectItem>
              <SelectItem value="category">A blocked category</SelectItem>
            </SelectContent>
          </Select>
        </Field>
        {watch === "website" ? (
          <Field id={`${id}-website`} label="Website">
            <Input
              id={`${id}-website`}
              value={domain}
              onChange={(event) => setDomain(event.target.value)}
              placeholder="example.com"
              maxLength={253}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
            />
          </Field>
        ) : (
          <CategoryField
            id={`${id}-category`}
            value={category}
            categories={categories}
            onChange={setCategory}
          />
        )}
        <Field id={`${id}-device`} label="Device">
          <Select value={device} onValueChange={(v) => setDevice(v ?? ALL)}>
            <SelectTrigger id={`${id}-device`} className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>All devices</SelectItem>
              {devices.map((row) => (
                <SelectItem key={row.id} value={row.id}>
                  {row.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Label className="flex items-center gap-2.5 text-sm font-normal">
          <Checkbox checked={notify} disabled={!canNotify} onCheckedChange={setNotify} />
          {canNotify
            ? "Notify me in this browser"
            : "Notifications aren’t available in this browser"}
        </Label>
      </FormDialog>
    </>
  );
}

function Field({ id, label, children }: { id: string; label: string; children: ReactNode }) {
  return (
    <div className="space-y-2">
      <Label htmlFor={id}>{label}</Label>
      {children}
    </div>
  );
}

function CategoryField({
  id,
  value,
  categories,
  onChange,
}: {
  id: string;
  value: string;
  categories: Categories;
  onChange: (category: string) => void;
}) {
  if (categories.isPending) return <p className="text-sm text-muted-foreground">Loading…</p>;
  if (categories.isError) {
    return (
      <div className="flex items-center gap-3">
        <p role="alert" className="text-sm text-destructive">
          Couldn’t load the categories.
        </p>
        <Button type="button" variant="outline" size="sm" onClick={() => void categories.refetch()}>
          Try again
        </Button>
      </div>
    );
  }
  const choices = categories.data.categories.filter((row) => row.enabled);
  if (!categories.data.classifier_enabled || choices.length === 0) {
    return (
      <p className="text-sm text-muted-foreground">
        No categories are set up.{" "}
        <Link
          to="/network/dns/blocking"
          className="text-primary underline-offset-4 hover:underline"
        >
          Set them up
        </Link>
      </p>
    );
  }
  return (
    <Field id={id} label="Category">
      <Select value={value} onValueChange={(v) => onChange(v ?? "")}>
        <SelectTrigger id={id} className="w-full">
          <SelectValue placeholder="Choose a category" />
        </SelectTrigger>
        <SelectContent>
          {choices.map((row) => (
            <SelectItem key={row.key} value={row.key}>
              {row.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );
}
