import { useEffect, useEffectEvent, useState } from "react";
import { Monitor, type LucideIcon } from "lucide-react";
import {
  Command,
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
  CommandShortcut,
} from "@vantyr/ui/components/command";
import { searchAgentTabs, type TabKey } from "@/features/agent-detail/lib/agentTabNav";
import { matchScore, type CommandDevice, type CommandTarget } from "./commandItems";

/** A tool of the device being viewed, e.g. Terminal or Websites. */
export interface CommandTool {
  id: TabKey;
  label: string;
  /** One line shown beside the name. */
  hint: string;
  icon: LucideIcon;
  onSelect: () => void;
}

const TOOL_PREFIX = "tool:";
/** Devices listed before anything is typed; the rest are a search away. */
const FIRST_DEVICES = 6;

/** Tools are matched like the in-page tool switcher; the first keyword of anything else is its name. */
function filterItems(value: string, search: string, keywords: string[] = []): number {
  if (!search.trim()) return 1;
  if (value.startsWith(TOOL_PREFIX)) {
    const rank = searchAgentTabs(search).indexOf(value.slice(TOOL_PREFIX.length) as TabKey);
    return rank < 0 ? 0 : 1 / (rank + 1);
  }
  const [label = "", ...others] = keywords;
  return matchScore(search, label, others);
}

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  pages: CommandTarget[];
  actions: CommandTarget[];
  /** Offered first, only while a device is open; `heading` names it. */
  tools?: { heading: string; items: CommandTool[]; onOverview: () => void };
  devices: CommandDevice[];
  onSelectDevice: (key: string) => void;
  onNavigate: (to: string) => void;
}

/** Global ⌘K / Ctrl+K palette: jump to a tool of the open device, a page or straight to a device. */
export function CommandMenu({
  open,
  onOpenChange,
  pages,
  actions,
  tools,
  devices,
  onSelectDevice,
  onNavigate,
}: Props) {
  const [search, setSearch] = useState("");
  const typed = search.trim() !== "";
  const changeOpen = (next: boolean) => {
    setSearch("");
    onOpenChange(next);
  };
  const toggleOpen = useEffectEvent(() => changeOpen(!open));
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      // A focused surface that already handled the chord (the remote desktop forwarding Ctrl+K)
      // owns it. Fullscreen hides this palette, so opening it there would only steal keys.
      if (event.defaultPrevented || document.fullscreenElement) return;
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        toggleOpen();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const run = (action: () => void) => {
    changeOpen(false);
    action();
  };
  const target = (item: CommandTarget) => (
    <CommandItem
      key={item.label}
      value={`page:${item.label}`}
      keywords={[item.label, ...(item.keywords ?? [])]}
      onSelect={() => run(() => onNavigate(item.to))}
    >
      <item.icon />
      {item.label}
    </CommandItem>
  );

  return (
    <CommandDialog
      open={open}
      onOpenChange={changeOpen}
      title="Command palette"
      description="Jump to a device, page or tool"
      // Short screens (landscape phones): sit near the top so the list never runs off the bottom.
      className="[@media(max-height:560px)]:top-2"
    >
      <Command filter={filterItems}>
        <CommandInput
          value={search}
          onValueChange={setSearch}
          placeholder={tools ? "Search tools, devices and pages…" : "Search devices and pages…"}
        />
        <CommandList className="max-h-[min(18rem,calc(100dvh-6rem))]">
          <CommandEmpty>No results.</CommandEmpty>
          {tools && tools.items.length > 0 && (
            <>
              <CommandGroup heading={tools.heading}>
                <CommandItem
                  value="overview"
                  keywords={["Overview", "live", "screen", "remote", "control", "desktop"]}
                  onSelect={() => run(tools.onOverview)}
                >
                  <Monitor />
                  <span className="shrink-0">Overview</span>
                  <CommandShortcut className="hidden min-w-0 truncate sm:inline">
                    Live screen and today
                  </CommandShortcut>
                </CommandItem>
                {tools.items.map((tool) => (
                  <CommandItem
                    key={tool.id}
                    value={`${TOOL_PREFIX}${tool.id}`}
                    onSelect={() => run(tool.onSelect)}
                  >
                    <tool.icon />
                    <span className="shrink-0">{tool.label}</span>
                    <CommandShortcut className="hidden min-w-0 truncate sm:inline">
                      {tool.hint}
                    </CommandShortcut>
                  </CommandItem>
                ))}
              </CommandGroup>
              <CommandSeparator />
            </>
          )}
          {devices.length > 0 && (
            <>
              <CommandGroup heading="Devices">
                {(typed ? devices : devices.slice(0, FIRST_DEVICES)).map((device) => (
                  <CommandItem
                    key={device.key}
                    value={`device:${device.key}`}
                    keywords={[device.label, ...device.keywords]}
                    onSelect={() => run(() => onSelectDevice(device.key))}
                  >
                    <span className="truncate">{device.label}</span>
                    <CommandShortcut>
                      {device.online ? <span className="sr-only">online</span> : "offline"}
                    </CommandShortcut>
                  </CommandItem>
                ))}
              </CommandGroup>
              <CommandSeparator />
            </>
          )}
          <CommandGroup heading="Pages">
            {pages.filter((page) => typed || !page.searchOnly).map(target)}
          </CommandGroup>
          {actions.length > 0 && (
            <CommandGroup heading="Actions">{actions.map(target)}</CommandGroup>
          )}
        </CommandList>
      </Command>
    </CommandDialog>
  );
}
