import { ArrowDownToLine, Pause, Play, Search, WrapText } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@vantyr/ui/components/input-group";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { useMemo, useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { agentQueries } from "@/api/queries/agents";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { SectionCard } from "@/components/common/SectionCard";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { LogViewer } from "@/features/agent-detail/components/LogViewer";
import { filterLog, logPlaceholder } from "@/features/agent-detail/lib/logView";
import { logPollInterval, logProblem, logRetry } from "@/features/agent-detail/lib/logPolling";
import { AuditTab } from "@/features/logs/AuditTab";
import { cn } from "@/lib/utils";

type SubView = "agent" | "audit";

const NO_SOURCES: { id: string; label: string; path: string }[] = [];

export function AgentLogsTab({ agentId }: { agentId: string }) {
  const [view, setView] = useState<SubView>("agent");
  const toggle = (
    <SegmentToggle<SubView>
      label="Which log"
      className="self-start"
      value={view}
      onChange={setView}
      options={[
        { value: "agent", label: "Device" },
        { value: "audit", label: "Audit" },
      ]}
    />
  );
  return view === "audit" ? (
    <div className="flex flex-col gap-4">
      {toggle}
      <AuditTab agentId={agentId} />
    </div>
  ) : (
    <DeviceLog key={agentId} agentId={agentId} toggle={toggle} />
  );
}

function DeviceLog({ agentId, toggle }: { agentId: string; toggle: ReactNode }) {
  const [autoRefresh, setAutoRefresh] = useState(true);
  const [following, setFollowing] = useState(true);
  const [wrap, setWrap] = useState(false);
  const [filter, setFilter] = useState("");
  const log = useAgentLogData(agentId, autoRefresh);

  const filtered = useMemo(() => filterLog(log.logText, filter), [log.logText, filter]);
  const placeholder = logPlaceholder({
    failed: log.tailFailed,
    waiting: log.loadingSources || log.tailPending,
    filtering: filter.trim() !== "",
    total: filtered.total,
  });

  return (
    <div className="flex flex-col gap-4">
      {toggle}
      {log.problem ? (
        <ActionNotice
          tone="warning"
          title={log.problem.title}
          action={<RetryButton pending={log.refreshing} onClick={() => void log.refresh()} />}
        >
          {log.problem.detail}
        </ActionNotice>
      ) : null}
      <SectionCard
        rows
        title={
          <SourcePicker
            sources={log.sources}
            value={log.sourceId}
            loading={log.loadingSources}
            onChange={(id) => {
              log.setSourceId(id);
              setFollowing(true);
            }}
          />
        }
        action={
          <>
            <InputGroup className="h-8 w-52">
              <InputGroupAddon>
                <Search />
              </InputGroupAddon>
              <InputGroupInput
                type="search"
                aria-label="Search the log"
                placeholder="Search"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
              />
            </InputGroup>
            <Button
              variant="ghost"
              size="icon-sm"
              aria-pressed={wrap}
              aria-label="Wrap long lines"
              title="Wrap long lines"
              onClick={() => setWrap((w) => !w)}
            >
              <WrapText className={cn(wrap && "text-primary")} />
            </Button>
            <CopyTextButton text={filtered.text} label="Copy" disabled={!filtered.text} />
            <Button
              variant="ghost"
              size="sm"
              title={autoRefresh ? "Stop adding new lines" : "Add new lines as they come"}
              onClick={() => {
                setAutoRefresh(!autoRefresh);
                if (!autoRefresh) setFollowing(true);
              }}
            >
              {autoRefresh ? <Pause /> : <Play />}
              {autoRefresh ? "Pause" : "Resume"}
            </Button>
          </>
        }
      >
        <div className="relative h-[clamp(16rem,calc(100dvh-18rem),60rem)] bg-muted/30">
          <LogViewer
            label="Device log"
            text={filtered.text}
            placeholder={placeholder}
            wrap={wrap}
            following={following}
            onFollowingChange={setFollowing}
          />
          {!following && filtered.text ? (
            <Button
              variant="secondary"
              size="sm"
              className="absolute right-5 bottom-5 shadow-md"
              onClick={() => setFollowing(true)}
            >
              <ArrowDownToLine /> Newest
            </Button>
          ) : null}
        </div>
      </SectionCard>
    </div>
  );
}

function SourcePicker({
  sources,
  value,
  loading,
  onChange,
}: {
  sources: { id: string; label: string; path: string }[];
  value: string;
  loading: boolean;
  onChange: (id: string) => void;
}) {
  return (
    <Select
      value={value}
      disabled={loading && sources.length === 0}
      onValueChange={(v) => {
        if (v) onChange(v);
      }}
    >
      <SelectTrigger aria-label="Log file" size="sm" className="w-56 max-w-full font-medium">
        <SelectValue placeholder={loading ? "Loading…" : "Choose a log"} />
      </SelectTrigger>
      <SelectContent>
        {sources.length === 0 ? (
          <div className="px-2 py-1.5 text-xs text-muted-foreground">No logs on this device</div>
        ) : (
          sources.map((s) => (
            <SelectItem key={s.id} value={s.id} title={s.path}>
              {s.label}
            </SelectItem>
          ))
        )}
      </SelectContent>
    </Select>
  );
}

function useAgentLogData(agentId: string, autoRefresh: boolean) {
  const [sourceId, setSourceId] = useState<string>("local_agent");
  const [refreshing, setRefreshing] = useState(false);

  const sourcesQuery = useQuery({ ...agentQueries.logSources(agentId), retry: logRetry });
  const sources = sourcesQuery.isError ? NO_SOURCES : (sourcesQuery.data?.sources ?? NO_SOURCES);
  const loadingSources = sourcesQuery.isFetching;
  // Fall back to the first source the agent offers when the current pick isn't one of them.
  if (sources.length > 0 && !sources.some((s) => s.id === sourceId)) {
    setSourceId(sources[0].id);
  }

  const tailQuery = useQuery({
    ...agentQueries.logTail(agentId, sourceId),
    refetchInterval: (query) => logPollInterval(autoRefresh, query.state.error),
    retry: logRetry,
  });
  const logText = tailQuery.isError ? "" : (tailQuery.data?.text ?? "");
  const failure = sourcesQuery.error ?? tailQuery.error;
  const problem = failure ? logProblem(failure) : null;

  /** Reload the tail, and the list of logs too when that is what failed. */
  const refresh = async () => {
    setRefreshing(true);
    try {
      if (sourcesQuery.isError) await sourcesQuery.refetch();
      await tailQuery.refetch();
    } finally {
      setRefreshing(false);
    }
  };

  return {
    sourceId,
    setSourceId,
    refreshing,
    sources,
    loadingSources,
    logText,
    problem,
    refresh,
    tailFailed: tailQuery.isError,
    tailPending: tailQuery.isPending,
  };
}
