import type { ReactNode } from "react";
import { Plus } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Skeleton } from "@vantyr/ui/components/skeleton";
import { EmptyState } from "@/components/common/EmptyState";
import { ListPagination } from "@/components/common/ListPagination";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SearchInput } from "@/components/common/SearchInput";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { errorText } from "@/api";
import { ErrorBanner } from "./RuleTabParts";

/** What the layout needs of `useRuleListView`: search, the current page and paging. */
interface ListViewState {
  query: string;
  setQuery: (query: string) => void;
  displayed: readonly unknown[];
  page: number;
  pages: number;
  setPage: (page: number) => void;
}

export interface RuleTabLayoutProps {
  /** What the tab lists, as it reads in messages: "app block rules", "scheduled scripts". */
  noun: string;
  /** The create button: "New rule", "New script". */
  createLabel: string;
  query: { isPending: boolean; isError: boolean; error: unknown; refetch: () => unknown };
  total: number;
  list: ListViewState;
  empty: { title: string; icon: ReactNode };
  /** What failed last, outside any dialog. */
  actionError: string | null;
  onDismissAction: () => void;
  /** Further banners shown above the list (for example a feed that failed). */
  banners?: ReactNode;
  onCreate: () => void;
  /** The rows for the current page. */
  rows: ReactNode;
  dialogs: ReactNode;
}

/**
 * The frame every rules tab shares: a failed first load with Try again, a skeleton, the first-run invitation,
 * then one card with search, the create button, the rows and paging. A failed refresh keeps the rows on screen.
 */
export function RuleTabLayout(props: RuleTabLayoutProps) {
  const { noun, createLabel, query, total, empty, onCreate, dialogs } = props;
  const retry = () => void query.refetch();

  // Only a first load that failed has nothing to show.
  if (query.isError && total === 0) {
    return (
      <LoadFailedCard
        message={`Couldn’t load ${noun}`}
        detail={errorText(query.error)}
        onRetry={retry}
      />
    );
  }
  if (query.isPending) return <Skeleton className="h-64 w-full rounded-xl" />;
  if (total === 0) {
    return (
      <>
        <EmptyState
          title={empty.title}
          icon={empty.icon}
          iconVariant="icon"
          action={
            <Button onClick={onCreate}>
              <Plus /> {createLabel}
            </Button>
          }
        />
        {dialogs}
      </>
    );
  }
  return <RuleTabMain {...props} retry={retry} />;
}

function RuleTabMain({
  noun,
  createLabel,
  query,
  list,
  actionError,
  onDismissAction,
  banners,
  onCreate,
  rows,
  dialogs,
  retry,
}: RuleTabLayoutProps & { retry: () => void }) {
  return (
    <div className="flex flex-col gap-4">
      {actionError && (
        <ErrorBanner message={actionError} actionLabel="Dismiss" onAction={onDismissAction} />
      )}
      {query.isError && (
        <ErrorBanner
          message={`Couldn’t refresh ${noun}: ${errorText(query.error)}`}
          actionLabel="Try again"
          onAction={retry}
        />
      )}
      {banners}
      <SectionCard rows label={noun.charAt(0).toUpperCase() + noun.slice(1)}>
        <div className="flex items-center justify-between gap-3 px-5 py-3">
          <SearchInput label={`Search ${noun}`} query={list.query} onChange={list.setQuery} />
          <Button className="h-9 shrink-0" onClick={onCreate}>
            <Plus /> {createLabel}
          </Button>
        </div>
        {list.displayed.length === 0 ? (
          <div role="status">
            <SectionEmpty>Nothing matches “{list.query.trim()}”</SectionEmpty>
          </div>
        ) : (
          rows
        )}
        <ListPagination page={list.page} pages={list.pages} onPageChange={list.setPage} />
      </SectionCard>
      {dialogs}
    </div>
  );
}
