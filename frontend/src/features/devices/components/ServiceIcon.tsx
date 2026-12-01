import { AppWindow, type LucideIcon } from "lucide-react";
import { serviceIcon, domainServiceIcon } from "../lib/serviceIcons";
export function ServiceIcon({
  name,
  domain = false,
  fallback: Fallback = AppWindow,
  className = "size-5",
}: {
  name: string;
  domain?: boolean;
  fallback?: LucideIcon;
  className?: string;
}) {
  const icon = domain ? domainServiceIcon(name) : serviceIcon(name);
  if (!icon)
    return <Fallback className={`${className} text-muted-foreground`} aria-hidden="true" />;
  const rgb = (icon.hex.match(/../g) ?? [])
    .map((v) => parseInt(v, 16) / 255)
    .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  const color =
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2] < 0.12 ? "#e2e8f0" : `#${icon.hex}`;
  return (
    <svg
      viewBox="0 0 24 24"
      className={className}
      fill={color}
      aria-hidden="true"
      data-service-icon={icon.slug}
    >
      <path d={icon.path} />
    </svg>
  );
}
