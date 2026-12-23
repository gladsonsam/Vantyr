import { Search, SlidersHorizontal, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuTrigger,
} from "@vantyr/ui/components/dropdown-menu";
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@vantyr/ui/components/input-group";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import type { AuditScope } from "./auditRows";

const SCOPE_OPTIONS: { value: AuditScope; label: string }[] = [
  { value: "all", label: "All" },
  { value: "auth", label: "Sign-ins" },
  { value: "operator", label: "Actions" },
];

const STATUS_OPTIONS = [
  { label: "All outcomes", value: "all" },
  { label: "Succeeded", value: "ok" },
  { label: "Failed", value: "error" },
  { label: "Rejected", value: "rejected" },
];

interface AuditToolbarProps {
  /** Left out where there is only one kind of record. */
  scope: AuditScope | undefined;
  onScope: (scope: AuditScope) => void;
  query: string;
  onQuery: (query: string) => void;
  status: string;
  onStatus: (status: string) => void;
  showSystem: boolean;
  onShowSystem: (show: boolean) => void;
  newestFirst: boolean;
  onToggleOrder: () => void;
  refreshing: boolean;
  onRefresh: () => void;
}

/** The ways to narrow the log, in the card's first row; the rarely used ones sit behind the options button. */
export function AuditToolbar({
  scope,
  onScope,
  query,
  onQuery,
  status,
  onStatus,
  showSystem,
  onShowSystem,
  newestFirst,
  onToggleOrder,
  refreshing,
  onRefresh,
}: AuditToolbarProps) {
  return (
    <div className="flex flex-wrap items-center gap-3 px-5 py-3">
      <InputGroup className="h-9 min-w-0 basis-full sm:w-64 sm:basis-auto">
        <InputGroupAddon>
          <Search />
        </InputGroupAddon>
        <InputGroupInput
          aria-label="Search audit log"
          placeholder="Search"
          value={query}
          onChange={(event) => onQuery(event.target.value)}
        />
        {query && (
          <InputGroupAddon align="inline-end">
            <InputGroupButton size="icon-xs" aria-label="Clear search" onClick={() => onQuery("")}>
              <X />
            </InputGroupButton>
          </InputGroupAddon>
        )}
      </InputGroup>
      {scope && (
        <SegmentToggle label="Kind" value={scope} options={SCOPE_OPTIONS} onChange={onScope} />
      )}
      <div className="ml-auto flex shrink-0 items-center gap-1">
        <Select value={status} onValueChange={(next) => onStatus(next ?? "all")}>
          <SelectTrigger aria-label="Filter by outcome" className="mr-1 w-36 pointer-coarse:h-9">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {STATUS_OPTIONS.map((option) => (
              <SelectItem key={option.value} value={option.value}>
                {option.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <DropdownMenu>
          <DropdownMenuTrigger
            render={
              <Button
                variant="ghost"
                size="icon-sm"
                className="text-muted-foreground hover:text-foreground pointer-coarse:size-9"
                aria-label="View options"
                title="View options"
              />
            }
          >
            <SlidersHorizontal />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-52">
            <DropdownMenuCheckboxItem
              checked={!showSystem}
              onCheckedChange={(checked) => onShowSystem(!checked)}
            >
              Hide system activity
            </DropdownMenuCheckboxItem>
            <DropdownMenuCheckboxItem checked={!newestFirst} onCheckedChange={onToggleOrder}>
              Oldest first
            </DropdownMenuCheckboxItem>
          </DropdownMenuContent>
        </DropdownMenu>
        <RefreshButton onClick={onRefresh} loading={refreshing} label="Refresh audit log" />
      </div>
    </div>
  );
}
