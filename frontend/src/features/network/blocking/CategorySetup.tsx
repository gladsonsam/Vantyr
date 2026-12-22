import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api/client";
import {
  homeCategories,
  homeCategoryKey,
  type HomeCategorySetup,
} from "@/api/endpoints/homeCategories";
import { RetryButton } from "@/components/common/ActionNotice";
import { SectionCard } from "@/components/common/SectionCard";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { cn } from "@/lib/utils";

/** The category names shown in the query log and used by alerts. It never changes what is blocked. */
export function CategorySetup({ home }: { home: string }) {
  const cache = useQueryClient();
  const status = useQuery({
    queryKey: homeCategoryKey(home),
    queryFn: () => homeCategories.status(home),
    retry: false,
    refetchInterval: (query) => (query.state.error ? false : 5000),
  });
  const setup = useMutation({
    mutationFn: () => homeCategories.prepare(home),
    retry: false,
    onSuccess: () => {
      void status.refetch();
      void cache.invalidateQueries({ queryKey: ["network-alerts", home, "categories"] });
    },
    onError: () => void status.refetch(),
  });
  const value = status.data;
  const busy = setup.isPending || value?.phase === "downloading" || value?.phase === "importing";
  const failed = status.isError || Boolean(value?.update_failed);
  const askOwner =
    value?.unavailable_reason === "instance_admin_required" &&
    (!value.ready || value.update_failed);
  return (
    <SectionCard rows label="Website categories">
      <SettingsRow
        label="Website categories"
        help={<CategoryHelp value={value} />}
        error={setup.isError ? errorText(setup.error) : null}
      >
        <div className="flex flex-wrap items-center gap-3 md:justify-end">
          <span
            role="status"
            className={cn(
              "flex items-center gap-2 text-sm",
              failed && !busy ? "text-warning" : "text-muted-foreground",
            )}
          >
            {status.isPending || busy ? <Spinner /> : null}
            {askOwner
              ? "Ask the person who set up Vantyr to turn these on"
              : categorySetupLabel(status, setup.isPending)}
          </span>
          {status.isError ? <RetryButton onClick={() => void status.refetch()} /> : null}
          {value?.can_prepare ? (
            <Button variant="outline" size="sm" disabled={busy} onClick={() => setup.mutate()}>
              {prepareLabel(value)}
            </Button>
          ) : null}
          {value?.unavailable_reason === "custom_source" ? (
            <Button
              variant="outline"
              size="sm"
              nativeButton={false}
              render={<Link to="/settings?section=data" />}
            >
              Settings
            </Button>
          ) : null}
        </div>
      </SettingsRow>
    </SectionCard>
  );
}

function CategoryHelp({ value }: { value: HomeCategorySetup | undefined }) {
  return (
    <>
      Names websites in the query log and alerts. It doesn’t block anything.
      {value?.builtin_source ? (
        <>
          {" "}
          From{" "}
          <a
            href="https://dsi.ut-capitole.fr/blacklists/"
            target="_blank"
            rel="noopener noreferrer"
            className="underline underline-offset-4"
          >
            UT Capitole
          </a>
          {value.last_updated_at ? (
            <>
              , updated <TimeAgo iso={value.last_updated_at} />
            </>
          ) : null}
          .
        </>
      ) : null}
    </>
  );
}

function prepareLabel(value: HomeCategorySetup): string {
  if (value.update_failed) return "Try again";
  return value.ready ? "Update" : "Set up";
}

function categorySetupLabel(
  status: import("@tanstack/react-query").UseQueryResult<HomeCategorySetup, Error>,
  starting: boolean,
): string {
  const value = status.data;
  if (status.isPending) return "Loading…";
  if (status.isError) return "Couldn’t load";
  if (value?.phase === "downloading") return "Downloading…";
  if (value?.phase === "importing") return "Preparing…";
  if (starting) return "Starting…";
  if (value?.update_failed) return value.ready ? "Couldn’t update" : "Setup didn’t finish";
  return value?.ready ? `${value.category_count} categories` : "Not set up";
}
