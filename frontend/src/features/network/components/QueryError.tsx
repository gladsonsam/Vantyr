import { isApiError } from "@/api";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SettingsSection } from "./SettingsSection";
import { UnavailableSection } from "./AvailabilityGate";

/** The failure of one Network query: no access, not on this server, or a retryable load failure. */
export function QueryError({
  title,
  error,
  scope,
  onRetry,
}: {
  title: string;
  error: unknown;
  /** What access this screen needs: "network_admin" or "network_events". */
  scope: string;
  onRetry: () => void;
}) {
  if (isApiError(error) && error.status === 403) {
    return (
      <SettingsSection title={title} bodyClassName="px-5 py-4">
        <p className="text-sm text-muted-foreground">
          {scope === "network_events"
            ? "This needs activity access."
            : "This needs administrator access."}{" "}
          Ask a network administrator to add you.
        </p>
      </SettingsSection>
    );
  }
  if (isApiError(error) && error.status === 404) {
    return <UnavailableSection title={title} reason="Not available on this server." />;
  }
  return <LoadFailedCard message={`Couldn’t load ${title.toLowerCase()}`} onRetry={onRetry} />;
}
