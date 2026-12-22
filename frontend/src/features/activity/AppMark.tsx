import { Lock, Moon } from "lucide-react";
import { AppIcon } from "@/components/common/AppIcon";
import { appColor, IDLE_APP } from "./appColor";
import { isLockScreenApp } from "./sessionTimeline";

/** An app's own icon, or its initial in the app's colour until the device has sent one. */
export function AppMark({
  agentId,
  exeName,
  name,
  size = 24,
}: {
  agentId: string | undefined;
  exeName: string;
  name: string;
  size?: number;
}) {
  // Locked or away: nobody was in an app.
  const away = exeName === IDLE_APP;
  if (away || isLockScreenApp(exeName))
    return (
      <span
        className="inline-flex shrink-0 items-center justify-center text-muted-foreground"
        style={{ width: size, height: size }}
        aria-hidden="true"
      >
        {away ? <Moon size={size * 0.7} /> : <Lock size={size * 0.7} />}
      </span>
    );
  const color = appColor(exeName);
  const initial = (
    <span
      aria-hidden="true"
      className="inline-flex shrink-0 items-center justify-center rounded-md font-semibold"
      style={{
        width: size,
        height: size,
        fontSize: size * 0.5,
        color,
        background: `color-mix(in oklab, ${color} 18%, transparent)`,
      }}
    >
      {name.charAt(0).toUpperCase()}
    </span>
  );
  return <AppIcon agentId={agentId ?? ""} exeName={exeName} size={size} fallback={initial} />;
}
