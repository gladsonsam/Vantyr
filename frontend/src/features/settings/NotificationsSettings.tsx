import { useQuery, useMutation } from "@tanstack/react-query";
import { ExternalLink } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { api, errorText } from "@/api";
import { notificationQueries } from "@/api/queries/notifications";
import type { NotificationProviderInfo, NotificationTestResult } from "@/api/types";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { RefreshButton } from "@/components/common/RefreshButton";
import { SectionEmpty } from "@/components/common/SectionCard";
import { DisclosureRow } from "./components/DisclosureRow";
import { SettingsCardBody, SettingsSection } from "./components/SettingsLayout";

const NO_RESULTS: NotificationTestResult[] = [];
const ROW = "flex min-h-12 flex-wrap items-center gap-x-4 gap-y-1 px-5 py-3 text-sm";

function SetupGuide({ url, label }: { url: string | null | undefined; label: string }) {
  if (!url) return null;
  return (
    <a
      href={url}
      target="_blank"
      rel="noreferrer"
      className="inline-flex min-h-6 items-center gap-1 text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
      aria-label={`${label} setup guide (opens in a new tab)`}
    >
      Guide <ExternalLink aria-hidden="true" className="size-3.5" />
    </a>
  );
}

/** A channel that delivers alerts, with what it answered to the last test. */
function ConfiguredRow({
  provider: p,
  result,
}: {
  provider: NotificationProviderInfo;
  result: NotificationTestResult | undefined;
}) {
  return (
    <li className={ROW}>
      <span className="min-w-0 flex-1 font-semibold">{p.label}</span>
      {result && !result.ok ? (
        <span className="min-w-0 text-destructive">
          Test failed: {result.error ?? "unknown error"}
        </span>
      ) : (
        <span className="text-success">{result ? "Test sent" : "Configured"}</span>
      )}
      <SetupGuide url={p.docs_url} label={p.label} />
    </li>
  );
}

/** A channel that is not set up, and the server variables that turn it on. */
function UnconfiguredRow({ provider: p }: { provider: NotificationProviderInfo }) {
  return (
    <li className={ROW} title={p.description}>
      <span className="w-32 shrink-0 font-medium">{p.label}</span>
      <span className="flex min-w-0 flex-1 basis-56 flex-wrap gap-x-4 gap-y-0.5 text-xs text-muted-foreground">
        {p.env_keys.map((key) => (
          <span key={key} className="break-all select-all">
            {key}
          </span>
        ))}
      </span>
      <SetupGuide url={p.docs_url} label={p.label} />
    </li>
  );
}

function ChannelList({
  providers,
  results,
}: {
  providers: NotificationProviderInfo[];
  results: NotificationTestResult[];
}) {
  const configured = providers.filter((p) => p.enabled);
  const unconfigured = providers.filter((p) => !p.enabled);
  return (
    <>
      {configured.length > 0 && (
        <ul aria-label="Configured channels" className="divide-y divide-border/50">
          {configured.map((p) => (
            <ConfiguredRow key={p.id} provider={p} result={results.find((r) => r.id === p.id)} />
          ))}
        </ul>
      )}
      {unconfigured.length > 0 && (
        <DisclosureRow
          label="Not set up"
          count={unconfigured.length}
          open={configured.length === 0}
        >
          <ul className="divide-y divide-border/50">
            {unconfigured.map((p) => (
              <UnconfiguredRow key={p.id} provider={p} />
            ))}
          </ul>
        </DisclosureRow>
      )}
      {providers.length === 0 && <SectionEmpty>No channels available</SectionEmpty>}
    </>
  );
}

/** The outcome of a test, for screen readers; each row shows its own. */
function testSummary(results: NotificationTestResult[]): string {
  if (results.length === 0) return "";
  const failed = results.filter((r) => !r.ok).length;
  return failed === 0 ? "Test sent to every channel" : `Test failed on ${failed} channels`;
}

/** Where alert matches are sent. Admin only: the server refuses everyone else. */
export function NotificationsSettings() {
  const query = useQuery(notificationQueries.status());
  const test = useMutation({ mutationFn: () => api.notificationsTest() });
  const providers = query.data?.providers ?? null;
  const results = test.data?.results ?? NO_RESULTS;
  const canTest = Boolean(providers?.some((p) => p.enabled));

  return (
    <SettingsSection
      title="Alert channels"
      help="Set a channel’s variables on the server, then restart it. Every alert goes to all configured channels."
      action={
        <>
          {canTest && (
            <Button
              variant="outline"
              size="sm"
              disabled={test.isPending}
              onClick={() => test.mutate()}
            >
              {test.isPending && <Spinner />} Send test
            </Button>
          )}
          <RefreshButton
            onClick={() => void query.refetch()}
            loading={query.isFetching}
            label="Refresh channels"
          />
        </>
      }
    >
      {query.isError && (
        <SettingsCardBody>
          <ActionNotice
            title={
              providers
                ? "Couldn’t refresh, so this list may be out of date"
                : "Couldn’t load alert channels"
            }
            action={<RetryButton pending={query.isFetching} onClick={() => void query.refetch()} />}
          >
            {errorText(query.error)}
          </ActionNotice>
        </SettingsCardBody>
      )}
      <p role="status" className="sr-only">
        {testSummary(results)}
      </p>
      {test.error && (
        <SettingsCardBody>
          <Alert variant="destructive">
            <AlertTitle>Test failed</AlertTitle>
            <AlertDescription>{errorText(test.error)}</AlertDescription>
          </Alert>
        </SettingsCardBody>
      )}
      {providers && <ChannelList providers={providers} results={results} />}
      {!providers && !query.isError && (
        <p
          role="status"
          className="flex items-center gap-2 px-5 py-4 text-sm text-muted-foreground"
        >
          <Spinner /> Loading…
        </p>
      )}
    </SettingsSection>
  );
}
