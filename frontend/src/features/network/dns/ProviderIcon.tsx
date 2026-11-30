import { HugeiconsIcon } from "@hugeicons/react";
import { BingIcon, GoogleIcon, YoutubeIcon } from "@hugeicons/core-free-icons";

const PROVIDERS = {
  google: { icon: GoogleIcon, name: "Google" },
  bing: { icon: BingIcon, name: "Bing" },
  youtube: { icon: YoutubeIcon, name: "YouTube" },
} as const;

export type SafeSearchProvider = keyof typeof PROVIDERS;

/** A provider's name with its icon, so the rows read at a glance. */
export function ProviderLabel({
  provider,
  label,
}: {
  provider: SafeSearchProvider;
  label?: string;
}) {
  const { icon, name } = PROVIDERS[provider];
  return (
    <span className="inline-flex items-center gap-2">
      <HugeiconsIcon
        icon={icon}
        className="size-4 shrink-0 text-muted-foreground"
        aria-hidden="true"
      />
      {label ?? name}
    </span>
  );
}
