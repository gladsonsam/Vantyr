import { useState } from "react";
import type { DevicePicture } from "@/features/devices/lib/devicePicture";
import { cn } from "@/lib/utils";

/** A device's still, filling its parent. It fades out once `hidden`, uncovering what is behind it. */
export function DeviceStill({
  picture,
  name,
  hidden = false,
  dimmed = false,
  className,
}: {
  picture: DevicePicture;
  name: string;
  hidden?: boolean;
  /** The device is off, so this is its past. */
  dimmed?: boolean;
  className?: string;
}) {
  const [failed, setFailed] = useState<string | null>(null);
  // A still carried over from the last page is already here; a downloaded one fades in.
  const carried = picture.src.startsWith("data:");
  const [loaded, setLoaded] = useState(carried);
  if (failed === picture.src) return null;
  return (
    <img
      src={picture.src}
      data-picture-at={picture.at}
      alt={`Screen of ${name}`}
      aria-hidden={hidden}
      loading={carried ? "eager" : "lazy"}
      draggable={false}
      onLoad={() => setLoaded(true)}
      onError={() => setFailed(picture.src)}
      className={cn(
        "pointer-events-none absolute inset-0 size-full transition-[opacity,transform,filter] duration-200 ease-settle",
        loaded && !hidden ? "opacity-100" : "opacity-0",
        dimmed && "brightness-50 grayscale",
        className,
      )}
    />
  );
}
