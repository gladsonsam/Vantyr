import { Fragment, useId, useState } from "react";
import { Ban, ChevronDown } from "lucide-react";
import { errorText } from "@/api";
import { useUpdateConnectionMutation } from "@/api/queries/network";
import type {
  NetworkAssignment,
  NetworkConnection,
  NetworkDevice,
  NetworkPerson,
} from "@/api/types";
import { Table, TableBody, TableCell, TableRow } from "@vantyr/ui/components/table";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { devicePresentation } from "@/features/devices/lib/deviceIcons";
import { ActionTableHeader } from "@/features/network/components/ActionTableHeader";
import { RowActions } from "@/features/network/components/RowActions";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { cn } from "@/lib/utils";
import {
  AddConnectionForm,
  AddDeviceForm,
  AssignForm,
  EditAssignmentForm,
  EditConnectionForm,
  EditDeviceForm,
} from "./HouseholdForms";
import { KIND_LABEL, ROLE_LABEL, STATUS_TONE, TYPE_LABEL } from "./labels";

export interface HouseholdInventory {
  household: string;
  isAdmin: boolean;
  persons: NetworkPerson[];
  devices: NetworkDevice[];
  assignments: NetworkAssignment[];
  connections: NetworkConnection[];
  /** Agent ids enrolled in this household. */
  agents: string[];
}

const nameOf = (persons: NetworkPerson[], id: string) =>
  persons.find((person) => person.id === id)?.display_name ?? "Unknown person";

function UserRow({
  inventory,
  assignment,
}: {
  inventory: HouseholdInventory;
  assignment: NetworkAssignment;
}) {
  const name = nameOf(inventory.persons, assignment.person_id);
  return (
    <li className="flex min-h-9 items-center gap-3">
      <span
        className={cn("min-w-0 flex-1 truncate", !assignment.active && "text-muted-foreground")}
      >
        {name}
      </span>
      <span className="text-muted-foreground">
        {assignment.active ? ROLE_LABEL[assignment.role] : "Inactive"}
      </span>
      {inventory.isAdmin ? (
        <EditAssignmentForm
          key={`${assignment.role}|${assignment.active}|${assignment.note}|${assignment.agent_id}`}
          household={inventory.household}
          assignment={assignment}
          title={`${name} on this device`}
        />
      ) : null}
    </li>
  );
}

function ConnectionRow({
  inventory,
  device,
  connection,
}: {
  inventory: HouseholdInventory;
  device: NetworkDevice;
  connection: NetworkConnection;
}) {
  const update = useUpdateConnectionMutation(inventory.household);
  const [error, setError] = useState<string | null>(null);
  const revoked = connection.status === "revoked" || connection.revoked_at !== null;
  const tone = STATUS_TONE[revoked ? "revoked" : connection.status];
  const kind = KIND_LABEL[connection.kind];
  const revoke = () =>
    update.mutate(
      { id: connection.id, status: "revoked", revoked_at: new Date().toISOString() },
      { onError: (e) => setError(errorText(e)) },
    );
  return (
    <li>
      <div className="flex min-h-9 items-center gap-3">
        <span className="min-w-0 flex-1 truncate">{kind}</span>
        {connection.last_seen_at ? (
          <span className="text-muted-foreground">
            <TimeAgo iso={connection.last_seen_at} />
          </span>
        ) : null}
        <span className={cn("font-medium", tone.text)}>{tone.label}</span>
        {inventory.isAdmin ? (
          <EditConnectionForm
            key={connection.updated_at}
            household={inventory.household}
            connection={connection}
            agents={inventory.agents}
            title={`${kind} on ${device.label}`}
          />
        ) : null}
        {inventory.isAdmin && !revoked ? (
          <RowActions
            name={`${kind} on ${device.label}`}
            actions={[
              {
                label: "Revoke",
                icon: <Ban />,
                disabled: update.isPending,
                confirm: { title: `Revoke ${kind} on ${device.label}?` },
                onSelect: revoke,
              },
            ]}
          />
        ) : null}
      </div>
      {error ? (
        <p role="alert" className="pb-2 text-destructive">
          {error}
        </p>
      ) : null}
    </li>
  );
}

/** Who uses the device and how it connects, with the ways to change either. */
function DeviceDetails({
  inventory,
  device,
  users,
  connections,
}: {
  inventory: HouseholdInventory;
  device: NetworkDevice;
  users: NetworkAssignment[];
  connections: NetworkConnection[];
}) {
  const { household, isAdmin, persons } = inventory;
  return (
    <div className="grid gap-x-10 gap-y-5 py-1 md:grid-cols-2">
      <div className="space-y-1">
        <h4 className="text-xs font-medium text-muted-foreground">Used by</h4>
        <ul>
          {users.map((assignment) => (
            <UserRow key={assignment.id} inventory={inventory} assignment={assignment} />
          ))}
        </ul>
        {isAdmin ? <AssignForm household={household} persons={persons} device={device} /> : null}
      </div>
      <div className="space-y-1">
        <h4 className="text-xs font-medium text-muted-foreground">Connects through</h4>
        <ul>
          {connections.map((connection) => (
            <ConnectionRow
              key={connection.id}
              inventory={inventory}
              device={device}
              connection={connection}
            />
          ))}
        </ul>
        {isAdmin ? <AddConnectionForm household={household} device={device} /> : null}
      </div>
    </div>
  );
}

function ownerText(device: NetworkDevice, users: NetworkAssignment[], persons: NetworkPerson[]) {
  const owner = users.find((user) => user.role === "owner" && user.active);
  if (owner) return nameOf(persons, owner.person_id);
  return device.shared ? "Shared" : null;
}

function DeviceRow({
  inventory,
  device,
}: {
  inventory: HouseholdInventory;
  device: NetworkDevice;
}) {
  const [open, setOpen] = useState(false);
  const detailId = useId();
  const users = inventory.assignments.filter((a) => a.device_id === device.id);
  const connections = inventory.connections.filter((c) => c.device_id === device.id);
  const Icon = devicePresentation(device.device_type, device.label).icon;
  return (
    <Fragment>
      <TableRow className="cursor-pointer" onClick={() => setOpen(!open)}>
        <TableCell className="max-w-0">
          <button
            type="button"
            aria-expanded={open}
            aria-controls={detailId}
            onClick={(event) => {
              event.stopPropagation();
              setOpen(!open);
            }}
            className="flex w-full min-w-0 items-center gap-3 rounded-sm text-left font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
          >
            <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
            <span className="truncate" title={device.label}>
              {device.label}
            </span>
            <ChevronDown
              className={cn(
                "size-3.5 shrink-0 text-muted-foreground transition-transform",
                open && "rotate-180",
              )}
              aria-hidden="true"
            />
          </button>
        </TableCell>
        <TableCell className="text-muted-foreground max-sm:hidden">
          {TYPE_LABEL[device.device_type]}
        </TableCell>
        <TableCell>{ownerText(device, users, inventory.persons)}</TableCell>
        <TableCell className="py-1.5 text-right" onClick={(event) => event.stopPropagation()}>
          {inventory.isAdmin ? (
            <EditDeviceForm
              key={device.updated_at}
              household={inventory.household}
              device={device}
            />
          ) : null}
        </TableCell>
      </TableRow>
      {open ? (
        <TableRow id={detailId} className="bg-muted/20 hover:bg-muted/20">
          <TableCell colSpan={4} className="whitespace-normal">
            <DeviceDetails
              inventory={inventory}
              device={device}
              users={users}
              connections={connections}
            />
          </TableCell>
        </TableRow>
      ) : null}
    </Fragment>
  );
}

/** Every device once: name, type, owner. Opening one shows who uses it and how it connects. */
export function HouseholdDevices({ inventory }: { inventory: HouseholdInventory }) {
  const { devices, household, isAdmin } = inventory;
  return (
    <SectionCard
      rows
      title="Devices"
      count={devices.length || undefined}
      action={isAdmin ? <AddDeviceForm household={household} /> : null}
    >
      {devices.length === 0 ? (
        <SectionEmpty>No devices yet</SectionEmpty>
      ) : (
        <Table className="[&_td]:px-5 [&_th]:px-5">
          <ActionTableHeader name="Name" detail="Type" last="Owner" />
          <TableBody>
            {devices.map((device) => (
              <DeviceRow key={device.id} inventory={inventory} device={device} />
            ))}
          </TableBody>
        </Table>
      )}
    </SectionCard>
  );
}
