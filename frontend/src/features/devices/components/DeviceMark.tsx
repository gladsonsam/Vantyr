import { createElement, type ComponentType } from "react";
import { OsBadge, type OsKind } from "@/components/common/OsBadge";
import { cn } from "@/lib/utils";

export type MarkPower = "on" | "away" | "off";
export type MarkShape = "monitor" | "laptop" | "other";

/** What the lit parts of the drawing are coloured with; `off` leaves the screen dark. */
const LIGHT: Record<MarkPower, string> = {
  on: "text-success",
  away: "text-warning",
  off: "text-muted-foreground",
};

/**
 * The device, drawn: a computer with its OS on the screen, or the type icon for anything else. The
 * screen says how it is: lit green when on, amber when nobody is at it, dark when off.
 */
export function DeviceMark({
  shape,
  power,
  os,
  icon,
}: {
  shape: MarkShape;
  power: MarkPower;
  os: OsKind;
  icon: ComponentType<{ size?: number; className?: string }>;
}) {
  return (
    <div
      data-shared="icon"
      aria-hidden="true"
      className={cn("relative h-14 w-[4.5rem] shrink-0 md:h-[4.5rem] md:w-[5.75rem]", LIGHT[power])}
    >
      {power === "off" ? null : (
        <span className="absolute inset-x-1 inset-y-0 rounded-full bg-current opacity-20 blur-xl" />
      )}
      {shape === "other" ? (
        <span className="absolute inset-y-0 left-1/2 flex aspect-square -translate-x-1/2 items-center justify-center rounded-2xl border border-current/30 bg-background">
          <span className="absolute inset-0 rounded-2xl bg-current opacity-10" />
          {createElement(icon, { size: 30, className: "relative" })}
        </span>
      ) : (
        <Computer laptop={shape === "laptop"} off={power === "off"} os={os} />
      )}
    </div>
  );
}

function Computer({ laptop, off, os }: { laptop: boolean; off: boolean; os: OsKind }) {
  return (
    <>
      <svg viewBox="0 0 92 72" fill="none" className="absolute inset-0 size-full">
        <rect
          x={laptop ? 12 : 5}
          y="3"
          width={laptop ? 68 : 82}
          height={laptop ? 50 : 52}
          rx="6"
          className="fill-background stroke-muted-foreground/60"
          strokeWidth="2"
        />
        <rect
          x={laptop ? 16 : 9}
          y="7"
          width={laptop ? 60 : 74}
          height={laptop ? 42 : 44}
          rx="3"
          fill="currentColor"
          opacity={off ? 0.07 : 0.2}
        />
        {laptop ? (
          <path
            d="M4 57h84l-4 8.5a4 4 0 0 1-3.6 2.5H11.6A4 4 0 0 1 8 65.5Z"
            className="fill-muted-foreground/60"
          />
        ) : (
          <path
            d="M40 55h12v8h9a3 3 0 0 1 0 6H31a3 3 0 0 1 0-6h9Z"
            className="fill-muted-foreground/60"
          />
        )}
      </svg>
      <span
        className={cn(
          "absolute inset-x-0 flex items-center justify-center",
          laptop ? "top-[10%] h-[58%]" : "top-[10%] h-[61%]",
        )}
      >
        <OsBadge os={os} size={44} className={off ? "opacity-60" : undefined} />
      </span>
    </>
  );
}
