import { useState } from "react";
import { Ban, BellRing, SquareTerminal, Unplug, type LucideIcon } from "lucide-react";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Skeleton } from "@vantyr/ui/components/skeleton";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { ListPagination } from "@/components/common/ListPagination";
import { RefreshButton } from "@/components/common/RefreshButton";
import { ScreenshotDialog } from "@/components/common/ScreenshotDialog";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { cn, fmtClock, fmtDateTime } from "@/lib/utils";
import { useAgentHref } from "@/features/devices/hooks/useAgentHref";
import { DayList } from "./components/DayList";
import { EventActions } from "./components/EventActions";
import { ExpandableText } from "./components/ExpandableText";
import { useGlobalEvents } from "./hooks/useGlobalEvents";
import { FEED_LIMIT, type EventFilter, type UnifiedEvent } from "./lib/globalEvents";
import { RUN_TONE_CLASS, runStatus } from "./lib/ruleSummary";

const PAGE_SIZE = 50;

const FILTERS: { value: EventFilter; label: string }[] = [
  { value: "all", label: "All" },
  { value: "alerts", label: "Alerts" },
  { value: "appblock", label: "App blocks" },
  { value: "scripts", label: "Scripts" },
  { value: "connections", label: "Connections" },
];

const TYPE_META: Record<
  UnifiedEvent["type"],
  { label: string; Icon: LucideIcon; className: string }
> = {
  alert: { label: "Alert", Icon: BellRing, className: "text-info" },
  appblock: { label: "App block", Icon: Ban, className: "text-destructive" },
  script: { label: "Script", Icon: SquareTerminal, className: "text-success" },
  connection: { label: "Connection", Icon: Unplug, className: "text-muted-foreground" },
};

const EMPTY_TEXT: Record<EventFilter, string> = {
  all: "No events yet",
  alerts: "No alerts yet",
  appblock: "No apps closed yet",
  scripts: "No script runs yet",
  connections: "No connections yet",
};

export function EventsGlobalTab() {
  const [filter, setFilter] = useState<EventFilter>("all");
  const [previewEventId, setPreviewEventId] = useState<number | null>(null);
  const [autoRefreshEnabled, setAutoRefreshEnabled] = useState(true);
  const [page, setPage] = useState(1);
  const feed = useGlobalEvents(filter, autoRefreshEnabled);

  const pagesCount = Math.max(1, Math.ceil(feed.events.length / PAGE_SIZE));
  const activePage = Math.min(page, pagesCount);
  const displayed = feed.events.slice((activePage - 1) * PAGE_SIZE, activePage * PAGE_SIZE);

  return (
    <div className="flex flex-col gap-4">
      {feed.failedFeeds.length > 0 && (
        <ActionNotice
          title={`Couldn’t load ${feed.failedFeeds.join(", ")}`}
          action={<RetryButton onClick={feed.refresh} />}
        />
      )}
      <SectionCard rows label="Rule events">
        <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3">
          <div className="max-w-full overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
            <SegmentToggle
              label="Event type"
              value={filter}
              options={FILTERS}
              onChange={(value) => {
                setFilter(value);
                setPage(1);
              }}
            />
          </div>
          <div className="flex items-center gap-3">
            <label
              className="flex cursor-pointer items-center gap-2 text-sm text-muted-foreground"
              title="Every 30 seconds"
            >
              <Checkbox
                checked={autoRefreshEnabled}
                onCheckedChange={(checked) => setAutoRefreshEnabled(checked === true)}
                aria-label="Auto-refresh every 30 seconds"
              />
              Auto-refresh
            </label>
            <RefreshButton onClick={feed.refresh} loading={feed.loading} />
          </div>
        </div>
        <EventList
          events={displayed}
          loading={feed.firstLoad}
          // With every feed down an "empty" list would be a claim; the notice above says what happened.
          emptyText={feed.allFailed ? "Events unavailable" : EMPTY_TEXT[filter]}
          onScreenshot={setPreviewEventId}
        />
        {feed.capped && activePage === pagesCount && (
          <SectionEmpty>Only the latest {FEED_LIMIT} of each kind are listed</SectionEmpty>
        )}
        <ListPagination page={activePage} pages={pagesCount} onPageChange={setPage} />
      </SectionCard>
      <ScreenshotDialog eventId={previewEventId} onClose={() => setPreviewEventId(null)} />
    </div>
  );
}

function EventList({
  events,
  loading,
  emptyText,
  onScreenshot,
}: {
  events: UnifiedEvent[];
  loading: boolean;
  emptyText: string;
  onScreenshot: (eventId: number) => void;
}) {
  const agentHref = useAgentHref();
  if (events.length === 0) {
    return loading ? (
      <Skeleton className="h-64 w-full rounded-none" />
    ) : (
      <SectionEmpty>{emptyText}</SectionEmpty>
    );
  }
  return (
    <DayList
      label="Events, newest first"
      items={events}
      timeOf={(event) => event.time}
      renderRow={(event) => (
        <EventRow
          key={event.id}
          event={event}
          activityHref={agentHref(event.agent_id, {
            search: `?tab=activity&at=${encodeURIComponent(event.time)}`,
          })}
          onScreenshot={onScreenshot}
        />
      )}
    />
  );
}

function EventRow({
  event,
  activityHref,
  onScreenshot,
}: {
  event: UnifiedEvent;
  /** The device's Agent tab at this event, once the device is known. */
  activityHref: string | null;
  onScreenshot: (eventId: number) => void;
}) {
  const { label, Icon, className } = TYPE_META[event.type];
  const when = fmtDateTime(event.time);
  const agentName = event.agent_name || "Unknown device";
  return (
    <li className="grid grid-cols-[minmax(0,1fr)_auto_4rem] items-center gap-x-4 gap-y-0.5 px-5 py-2 text-sm transition-colors hover:bg-muted/40 md:grid-cols-[minmax(0,1.1fr)_minmax(0,0.8fr)_minmax(0,1.6fr)_5rem_4rem]">
      <div className="flex min-w-0 items-center gap-3">
        <Icon className={cn("size-4 shrink-0", className)} aria-hidden />
        <span className="sr-only">{label}: </span>
        <span className="truncate font-medium" title={event.rule_name}>
          {event.rule_name || label}
        </span>
      </div>
      <span className="order-last col-span-3 truncate pl-7 text-muted-foreground md:order-none md:col-span-1 md:pl-0">
        {agentName}
      </span>
      <EventDetail event={event} />
      <time
        dateTime={event.time}
        title={when}
        className="text-right text-muted-foreground tabular-nums"
      >
        {fmtClock(event.time)}
      </time>
      <EventActions
        when={when}
        agentName={agentName}
        screenshotId={event.has_screenshot ? event.screenshot_id : undefined}
        screenshotMissing={Boolean(event.screenshot_requested)}
        activityHref={activityHref}
        onScreenshot={onScreenshot}
      />
    </li>
  );
}

/** What matched, which app was closed, or how a script went and what it printed. */
function EventDetail({ event }: { event: UnifiedEvent }) {
  const status = event.status ? runStatus(event.status) : null;
  // An app block rule without a name is listed under the app itself.
  const detail = event.detail === event.rule_name ? "" : event.detail;
  return (
    <div
      className={cn(
        "order-last col-span-3 flex min-w-0 gap-3 pl-7 text-muted-foreground md:order-none md:col-span-1 md:pl-0",
        !status && !detail && "max-md:hidden",
      )}
    >
      {status && (
        <span className={cn("shrink-0", RUN_TONE_CLASS[status.tone])}>{status.label}</span>
      )}
      {detail && (
        <div className="min-w-0 flex-1">
          <ExpandableText text={detail} />
        </div>
      )}
    </div>
  );
}
