import { navigateShared, pageScroller } from "@/app/shell/sharedNavigation";
import type { DeviceRow } from "./deviceModel";
import { rememberPicture } from "./devicePicture";

let listScroll = 0;

/** A device's card or row on the Devices page, by agent id or, without an agent, by row key. */
const inList = (id: string) => document.querySelector(`[data-device="${CSS.escape(id)}"]`);

/** Loads the device pages ahead of the click, so opening one never waits for code. */
export function preloadDevicePages() {
  void import("@/features/devices/DeviceLayout");
  void import("@/features/devices/pages/DeviceOverviewPage");
  void import("@/features/agent-detail/AgentToolsRoute");
}

/** Opens a device from the list: its card's picture, icon and name become the device page's. */
export function openDevice(id: string, go: () => void) {
  const from = inList(id);
  const scroller = pageScroller();
  rememberPicture(id, from);
  listScroll = scroller?.scrollTop ?? 0;
  navigateShared(go, {
    from,
    arrive: () => {
      if (scroller) scroller.scrollTop = 0;
      return null;
    },
  });
}

/** Back to the list, where the screen shrinks into the device's card again. */
export function closeDevice(row: DeviceRow, go: () => void) {
  const id = row.agentId ?? row.key;
  rememberPicture(id, document);
  navigateShared(go, {
    arrive: () => {
      const scroller = pageScroller();
      if (scroller) scroller.scrollTop = listScroll;
      return inList(id);
    },
  });
}
