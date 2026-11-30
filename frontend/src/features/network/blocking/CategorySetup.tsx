import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Check, Tags } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api/client";
import { homeCategories, homeCategoryKey } from "@/api/endpoints/homeCategories";
import { HelpTip } from "@/components/common/HelpTip";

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
  let label = "Not set up";
  if (status.isPending) label = "Loading…";
  else if (status.isError) label = "Couldn’t load category setup.";
  else if (value?.phase === "downloading") label = "Downloading…";
  else if (value?.phase === "importing") label = "Preparing…";
  else if (setup.isPending) label = "Starting…";
  else if (value?.update_failed)
    label = value.ready
      ? "Using saved categories / update needs attention"
      : "Setup needs another try";
  else if (value?.ready) label = `${value.category_count} categories ready`;
  return (
    <section aria-label="Website categories" className="space-y-3 border-y border-border py-5">
      <div className="flex flex-wrap items-center gap-3">
        <Tags className="size-5 shrink-0 text-muted-foreground" aria-hidden="true" />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <h3 className="text-sm font-semibold">Website categories</h3>
            <HelpTip>
              Downloads shared category lists for activity and alerts. Your blocking choices stay
              unchanged. Some websites may remain unclassified.
            </HelpTip>
          </div>
          <p role="status" className="mt-1 flex items-center gap-2 text-sm text-muted-foreground">
            {status.isPending || busy ? (
              <Spinner />
            ) : !status.isError && value?.ready ? (
              <Check className="size-4" aria-hidden="true" />
            ) : null}
            {label}
          </p>
        </div>
        {status.isError ? (
          <Button variant="outline" onClick={() => void status.refetch()}>
            Retry
          </Button>
        ) : value?.can_prepare ? (
          <Button variant="outline" disabled={busy} onClick={() => setup.mutate()}>
            {value.update_failed ? "Try again" : value.ready ? "Update" : "Set up categories"}
          </Button>
        ) : value?.unavailable_reason === "custom_source" ? (
          <Link
            to="/settings?section=data"
            className="text-sm text-primary underline underline-offset-4"
          >
            Advanced settings
          </Link>
        ) : null}
      </div>
      {value?.unavailable_reason === "instance_admin_required" &&
      (!value.ready || value.update_failed) ? (
        <p className="text-sm text-muted-foreground">
          Ask the person who set up Vantyr to manage categories.
        </p>
      ) : null}
      {setup.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(setup.error)}
        </p>
      ) : null}
      {value ? (
        <details className="text-xs text-muted-foreground">
          <summary className="cursor-pointer">List details</summary>
          <div className="mt-2 space-y-2">
            {value?.builtin_source ? (
              <a
                href="https://dsi.ut-capitole.fr/blacklists/"
                target="_blank"
                rel="noopener noreferrer"
                className="underline underline-offset-4"
              >
                Setup source: UT Capitole categories
              </a>
            ) : (
              <p>Custom category source</p>
            )}
            {value?.last_updated_at ? (
              <p>Last prepared {new Date(value.last_updated_at).toLocaleString()}</p>
            ) : null}
          </div>
        </details>
      ) : null}
    </section>
  );
}
