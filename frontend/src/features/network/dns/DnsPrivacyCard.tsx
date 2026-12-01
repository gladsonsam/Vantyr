import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { History } from "lucide-react";
import { Input } from "@vantyr/ui/components/input";
import { Button } from "@vantyr/ui/components/button";
import { api, errorText } from "@/api";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { SettingsActionBar } from "./SettingsActionBar";

export function DnsPrivacyCard({ householdId }: { householdId: string }) {
  const queryKey = ["network", householdId, "dns-privacy"];
  const cache = useQueryClient();
  const settings = useQuery({ queryKey, queryFn: () => api.dnsPrivacy(householdId) });
  const [draft, setDraft] = useState<{ days: string; count: string; basis: number } | null>(null);
  const saved = settings.data;
  const days = draft?.days ?? String(saved?.keep_days ?? "");
  const count = draft?.count ?? String(saved?.max_queries ?? "");
  const dirty =
    draft !== null && (days !== String(saved?.keep_days) || count !== String(saved?.max_queries));
  const valid = validRetention(saved, days, count);
  const stale = draft !== null && draft.basis !== saved?.version;
  const mutation = useMutation({
    mutationFn: () =>
      api.dnsPrivacySave(householdId, {
        expected_version: draft?.basis ?? saved!.version,
        keep_days: Number(days),
        max_queries: Number(count),
      }),
    onSuccess: async (value) => {
      cache.setQueryData(queryKey, value);
      setDraft(null);
      await cache.invalidateQueries({ queryKey: ["network", householdId] });
    },
  });
  return (
    <SettingsSection
      title="Query log privacy"
      icon={<History />}
      help="Older queries are deleted automatically. Saving a shorter age or count limit deletes older queries immediately. Per-device activity switches control which requests the gateway reports."
    >
      {saved ? (
        <>
          <RetentionFields
            saved={saved}
            days={days}
            mutation={mutation}
            setDraft={setDraft}
            count={count}
            draft={draft}
          />
          {mutation.isError ? (
            <p role="alert" className="px-5 pb-4 text-sm text-destructive">
              {errorText(mutation.error)}
            </p>
          ) : null}
          <SettingsActionBar
            dirty={dirty}
            note="Applies to this household’s saved DNS activity"
            warning={
              stale ? "Retention changed elsewhere. Discard this draft and reload." : undefined
            }
            busy={mutation.isPending}
            onDiscard={() => {
              setDraft(null);
              void settings.refetch();
            }}
            onSave={() => mutation.mutate()}
            saveDisabled={!dirty || !valid || stale}
            saveLabel="Save retention"
          />
        </>
      ) : (
        <div className="px-5 py-4 text-sm text-muted-foreground">
          {settings.isError ? (
            <>
              <p>Could not load query retention.</p>
              <Button size="sm" variant="outline" onClick={() => void settings.refetch()}>
                Retry
              </Button>
            </>
          ) : (
            "Loading query retention…"
          )}
        </div>
      )}
    </SettingsSection>
  );
}

function RetentionFields({
  saved,
  days,
  mutation,
  setDraft,
  count,
  draft,
}: {
  saved: import("../../../api/types").DnsPrivacyView;
  days: string;
  mutation: import("@tanstack/react-query").UseMutationResult<
    import("../../../api/types").DnsPrivacyView,
    Error,
    void,
    unknown
  >;
  setDraft: import("react").Dispatch<
    import("react").SetStateAction<{ days: string; count: string; basis: number } | null>
  >;
  count: string;
  draft: { days: string; count: string; basis: number } | null;
}) {
  return (
    <div className="grid gap-4 px-5 py-4 sm:grid-cols-2">
      <label className="space-y-2 text-sm">
        Keep queries for (days)
        <Input
          type="number"
          min={1}
          max={saved.max_keep_days}
          value={days}
          disabled={mutation.isPending}
          onChange={(e) =>
            setDraft({ days: e.target.value, count, basis: draft?.basis ?? saved.version })
          }
        />
        <span className="block text-xs text-muted-foreground">
          From 1 to {saved.max_keep_days} days, within this server’s limit.
        </span>
      </label>
      <label className="space-y-2 text-sm">
        Maximum saved queries
        <Input
          type="number"
          min={1}
          max={saved.max_query_limit}
          value={count}
          disabled={mutation.isPending}
          onChange={(e) =>
            setDraft({ days, count: e.target.value, basis: draft?.basis ?? saved.version })
          }
        />
        <span className="block text-xs text-muted-foreground">
          Up to {saved.max_query_limit.toLocaleString()} across the household.
        </span>
      </label>
    </div>
  );
}

function validRetention(
  saved: import("@/api/types").DnsPrivacyView | undefined,
  days: string,
  count: string,
) {
  return (
    saved &&
    /^\d+$/.test(days) &&
    Number(days) >= 1 &&
    Number(days) <= saved.max_keep_days &&
    /^\d+$/.test(count) &&
    Number(count) >= 1 &&
    Number(count) <= saved.max_query_limit
  );
}
