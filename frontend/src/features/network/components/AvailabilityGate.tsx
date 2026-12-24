import { SettingsSection } from "./SettingsSection";

/** A section whose backing API does not exist yet. It says so plainly instead of showing a value. */
export function UnavailableSection({ title, reason }: { title: string; reason: string }) {
  return (
    <SettingsSection title={title} bodyClassName="px-5 py-4">
      <p className="text-sm text-muted-foreground">{reason}</p>
    </SettingsSection>
  );
}
