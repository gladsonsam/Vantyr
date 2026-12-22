import {
  Cpu,
  Laptop,
  Camera,
  Speaker,
  Printer,
  Server,
  Watch,
  Gamepad2,
  MonitorSmartphone,
  Monitor,
  Router,
  Smartphone,
  Tablet,
  Tv,
  Wifi,
  type LucideIcon,
} from "lucide-react";
import type { NetworkDeviceType } from "@/api/types";
import { AGENT_ICON_MAP, isAgentIconKey } from "@/features/fleet/lib/agentIcons";

export const DEVICE_TYPE_ICON: Record<NetworkDeviceType, LucideIcon> = {
  computer: Monitor,
  phone: Smartphone,
  tablet: Tablet,
  tv: Tv,
  router: Router,
  switch: Router,
  ap: Wifi,
  iot: Cpu,
  other: MonitorSmartphone,
  unknown: MonitorSmartphone,
};

export const DEVICE_TYPE_LABEL: Record<NetworkDeviceType, string> = {
  computer: "Computer",
  phone: "Phone",
  tablet: "Tablet",
  tv: "TV",
  router: "Router",
  switch: "Switch",
  ap: "Access point",
  iot: "Smart device",
  other: "Device",
  unknown: "Device",
};

/** A device that runs the agent is a computer, drawn with the icon chosen for it on the Devices page. */
export function agentIcon(icon: string | null | undefined) {
  return AGENT_ICON_MAP[isAgentIconKey(icon) ? icon : "monitor"].Icon;
}

/** A name-based suggestion only; never rewrites the parent's saved device type. */
export function devicePresentation(type: NetworkDeviceType, label: string) {
  const name = label.toLowerCase();
  if (type !== "other" && type !== "unknown" && type !== "computer")
    return { icon: DEVICE_TYPE_ICON[type], label: DEVICE_TYPE_LABEL[type] };
  if (/laptop|macbook|notebook|chromebook|thinkpad|surface book/.test(name))
    return { icon: Laptop, label: "Laptop" };
  if (
    type === "computer" ||
    /(?:^|[\s_-])(?:mac|imac|pc)(?:$|[\s_-])|desktop|workstation/.test(name)
  )
    return { icon: Monitor, label: "Computer" };
  if (
    /iphone|galaxy.*(?:phone|s\d)|(?:^|[- ])s\d{2}(?:$|[- ])|android phone|pixel[- ]?\d|sm-s\d/.test(
      name,
    )
  )
    return { icon: Smartphone, label: "Phone" };
  if (/ipad|tablet/.test(name)) return { icon: Tablet, label: "Tablet" };
  if (/camera|doorbell|frigate|reolink/.test(name)) return { icon: Camera, label: "Camera" };
  if (/printer|epson|laserjet|deskjet/.test(name)) return { icon: Printer, label: "Printer" };
  if (/server|proxmox|truenas|debian vm|nas(?:$|[- ])/.test(name))
    return { icon: Server, label: "Server" };
  if (/watch|sm-r\d/.test(name)) return { icon: Watch, label: "Watch" };
  if (/soundbar|speaker|soundtouch|nest|echo/.test(name))
    return { icon: Speaker, label: "Speaker" };
  if (/(?:^|[- ])tv(?:$|[- ])|television/.test(name)) return { icon: Tv, label: "TV" };
  if (/playstation|xbox|nintendo/.test(name)) return { icon: Gamepad2, label: "Game console" };
  if (/router|gateway|dream machine/.test(name)) return { icon: Router, label: "Router" };
  if (
    /bulb|plug|shelly|esp32|esp(?:$|[- ])|aircon|vacuum|roborock|garage|solar|home assistant|power strip|alarm/.test(
      name,
    )
  )
    return { icon: Cpu, label: "Smart device" };
  return { icon: DEVICE_TYPE_ICON[type], label: DEVICE_TYPE_LABEL[type] };
}
