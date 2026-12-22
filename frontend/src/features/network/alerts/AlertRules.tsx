import { Bell, BellOff, BellRing, Trash2 } from "lucide-react";
import { Table, TableBody, TableCell, TableRow } from "@vantyr/ui/components/table";
import type { NetworkAlertRule } from "@/api/endpoints/networkAlerts";
import type { NetworkDevice } from "@/api/types/network";
import { Switch } from "@/components/common/SettingsSwitch";
import { ActionTableHeader } from "@/features/network/components/ActionTableHeader";
import { RowActions } from "@/features/network/components/RowActions";

function conditionText({ settings: { condition } }: NetworkAlertRule): string {
  switch (condition.kind) {
    case "domain":
      return condition.host;
    case "keyword":
      return condition.pattern;
    case "path":
      return condition.host + condition.path;
    case "url":
      return condition.origin + condition.path;
    case "blocked_category":
      return condition.category_key;
  }
}

function deviceText({ settings: { scope } }: NetworkAlertRule, devices: NetworkDevice[]): string {
  if (scope.kind === "household") return "All devices";
  return devices.find((row) => row.id === scope.device_id)?.label ?? "Unknown device";
}

/** What is being watched. A lit bell means this person is notified. */
export function AlertRules({
  rules,
  devices,
  ownBinding,
  canNotify,
  pending,
  onToggle,
  onNotify,
  onDelete,
}: {
  rules: NetworkAlertRule[];
  devices: NetworkDevice[];
  /** This person's notification id; null before they turned any on, undefined when it isn't known. */
  ownBinding: string | null | undefined;
  canNotify: boolean;
  pending: boolean;
  onToggle: (rule: NetworkAlertRule, enabled: boolean) => void;
  onNotify: (rule: NetworkAlertRule, notify: boolean) => void;
  onDelete: (rule: NetworkAlertRule) => Promise<unknown>;
}) {
  return (
    <Table className="[&_td]:px-5 [&_th]:px-5">
      <ActionTableHeader name="Watching" detail="Device" last="On" />
      <TableBody>
        {rules.map((rule) => {
          const { name, enabled, recipient_binding_ids } = rule.settings;
          const notified = Boolean(
            ownBinding && recipient_binding_ids.some((id) => id === ownBinding),
          );
          const Icon = notified ? BellRing : Bell;
          return (
            <TableRow key={rule.id}>
              <TableCell className="max-w-0">
                <span className="flex items-center gap-3">
                  <Icon
                    className={
                      notified
                        ? "size-4 shrink-0 text-primary"
                        : "size-4 shrink-0 text-muted-foreground"
                    }
                    aria-label={notified ? "Notifies you" : undefined}
                    aria-hidden={notified ? undefined : true}
                  />
                  <span className="min-w-0 truncate font-medium" title={conditionText(rule)}>
                    {name}
                  </span>
                </span>
              </TableCell>
              <TableCell className="whitespace-nowrap text-muted-foreground max-sm:hidden">
                {deviceText(rule, devices)}
              </TableCell>
              <TableCell>
                <Switch
                  aria-label={`Turn on ${name}`}
                  checked={enabled}
                  disabled={pending}
                  onCheckedChange={(on) => onToggle(rule, on)}
                />
              </TableCell>
              <TableCell className="w-px">
                <RowActions
                  name={name}
                  actions={[
                    {
                      label: notified ? "Stop notifying me" : "Notify me",
                      icon: notified ? <BellOff /> : <BellRing />,
                      disabled: pending || ownBinding === undefined || (!canNotify && !notified),
                      onSelect: () => onNotify(rule, !notified),
                    },
                    {
                      label: "Delete",
                      icon: <Trash2 />,
                      disabled: pending,
                      confirm: { title: `Delete the alert for ${name}?` },
                      onSelect: () => onDelete(rule),
                    },
                  ]}
                />
              </TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}
