import { RecallCaptureContext } from "./RecallCaptureContext";
import {
  contextFiltersActive,
  EMPTY_CONTEXT_FILTERS,
  parseRecallFilters,
} from "@/features/recall/lib/recallContext";
import type { RecallContextFilters } from "@/api/types";
import { fleetServerScope } from "@/hooks/useVerifiedUser";
import { RecallImage } from "./RecallImage";
import { groupSearchHits } from "@/features/recall/lib/recallSearchGroups";
import type { ChangeEvent, ReactNode } from "react";
import {
  useCallback,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@vantyr/ui/components/input-group";
import { Popover, PopoverContent, PopoverTrigger } from "@vantyr/ui/components/popover";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { Search as SearchIcon, SlidersHorizontal, X } from "lucide-react";
import { api, errorText } from "@/api";
import type { ScreenFrameSearchResult } from "@/api/types";
import {
  deviceTime,
  parseSavedSearch,
  readItems,
  writeItems,
  type SavedSearch,
} from "@/features/recall/lib/recallRetrieval";
import type { HistorySearchOpts } from "@/api";
import { momentIn } from "@/features/recall/lib/recallFormat";
import { onSessionExpired } from "@/api/sessionExpiry";

/** Thumbnail width per result row. */
const RESULT_W = 160;

/** Render a `ts_headline` snippet, bolding the `[[[…]]]`-delimited matches (no HTML). */
function renderSnippet(snippet: string): ReactNode[] {
  let offset = 0;
  return snippet.split(/(\[\[\[.*?\]\]\])/g).map((part) => {
    const key = `${offset}:${part}`;
    offset += part.length;
    const m = /^\[\[\[(.*?)\]\]\]$/.exec(part);
    return m ? (
      <strong key={key} className="text-primary">
        {m[1]}
      </strong>
    ) : (
      <span key={key}>{part}</span>
    );
  });
}

interface RecallSearchProps {
  agentId: string;
  /** Restrict hits to the display being replayed, matching what the player shows. */
  monitor: number | null;
  onSeek: (iso: string, monitor?: number | null, frameId?: number) => void;
  timezone: string | null;
  range?: { fromMs: number; toMs: number };
  preferencesKey?: string | null;
  initialSearch?: SavedSearch | null;
  initialSearchError?: string | null;
  onSearchStateChange?: (search: SavedSearch | null) => void;
}

/** Each device/display/server gets an independent draft and request lifecycle. */
export function RecallSearch(props: RecallSearchProps) {
  const server = useSyncExternalStore(subscribeServerScope, fleetServerScope, emptyServerScope);
  const key = JSON.stringify([props.agentId, props.monitor, server]);
  // Each session receives one seed. A display change keeps the latest draft but
  // targets the new display; a server change never replays another server's seed.
  const [session, setSession] = useState(() => ({
    key,
    server,
    seed: props.initialSearch,
    error: props.initialSearchError,
  }));
  if (session.key !== key) {
    const seed =
      session.server === server && props.initialSearch
        ? { ...props.initialSearch, monitor: props.monitor }
        : null;
    setSession({
      key,
      server,
      seed,
      error: session.server === server ? props.initialSearchError : null,
    });
  }
  return (
    <RecallSearchSession
      key={session.key}
      {...props}
      initialSearch={session.seed}
      initialSearchError={session.error}
      server={server}
    />
  );
}

function subscribeServerScope(change: () => void) {
  window.addEventListener("storage", change);
  window.addEventListener("focus", change);
  return () => {
    window.removeEventListener("storage", change);
    window.removeEventListener("focus", change);
  };
}
function emptyServerScope() {
  return "";
}

/** OCR full-text search over an agent's captured screens, with frame previews. */
type SearchSessionProps = RecallSearchProps & { server: string };
function RecallSearchSession(props: SearchSessionProps) {
  const model = useRecallSearchModel(props);
  return <SearchPanel model={model} props={props} />;
}
function useRecallSearchModel({
  agentId,
  monitor,
  range,
  timezone,
  preferencesKey,
  initialSearch,
  initialSearchError,
  onSearchStateChange,
  server,
}: SearchSessionProps) {
  const {
    searchMonitor,
    setSearchMonitor,
    query,
    setQuery,
    filters,
    setFilters,
    restoredBounds,
    setRestoredBounds,
    linkedError,
    setLinkedError,
    scope,
    setScope,
    sort,
    setSort,
    from,
    setFrom,
    to,
    setTo,
    resetDraft,
  } = useRecallSearchDraft({ initialSearch, initialSearchError, monitor });
  const requestScope = JSON.stringify([agentId, monitor, preferencesKey, server]);
  const latestScope = useRef(requestScope);
  const abort = useRef<AbortController | null>(null);
  const publishSearchLocation = useEffectEvent((search: SavedSearch | null) =>
    onSearchStateChange?.(search),
  );
  // The draft-restore and fetch callbacks below read these between renders;
  // mirror the latest props here (before the layout effects that consume them)
  // so they never close over a stale render snapshot.
  useLayoutEffect(() => {
    latestScope.current = requestScope;
  });
  const [results, setResults] = useState<ScreenFrameSearchResult[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [cursor, setCursor] = useState<string | null>(null);
  const [complete, setComplete] = useState<boolean | null>(null);
  const [savedState, setSavedState] = useState<{
    key: string | null | undefined;
    items: SavedSearch[];
  }>({ key: preferencesKey, items: [] });
  const saved = savedState.key === preferencesKey ? savedState.items : [];
  const setSaved = (items: SavedSearch[]) => setSavedState({ key: preferencesKey, items });
  // Saved searches live in this browser for this server/user/device scope; a
  // new scope reloads them during render.
  const [prevSavedScope, setPrevSavedScope] = useState(preferencesKey);
  if (prevSavedScope !== preferencesKey) {
    setPrevSavedScope(preferencesKey);
    setSavedState({
      key: preferencesKey,
      items: preferencesKey
        ? readItems<unknown>(`${preferencesKey}:searches`)
            .map(parseSavedSearch)
            .filter((s): s is SavedSearch => s !== null)
        : [],
    });
  }
  // The last executed search: read by the status line and the save/refresh
  // actions, so it lives in state rather than a ref.
  const [frozen, setFrozen] = useState<{
    query: string;
    opts: HistorySearchOpts;
  } | null>(null);
  const busy = useRef(false);
  const seenCursors = useRef(new Set<string>());
  const generation = useRef(0);
  const cancelPendingRequest = useCallback(() => {
    generation.current++;
    abort.current?.abort();
    abort.current = null;
    busy.current = false;
  }, []);
  const invalidate = useCallback(() => {
    generation.current++;
    abort.current?.abort();
    abort.current = null;
    busy.current = false;
    setFrozen(null);
    setCursor(null);
    setComplete(null);
    setResults(null);
    setError(null);
    setSearching(false);
  }, []);
  const lastVerified = useRef(preferencesKey ?? null);
  // A new request scope discards the previous round's results during render;
  // the layout effect below only cancels the in-flight work and replays the
  // draft seed, which must read the latest refs.
  const [prevRequestScope, setPrevRequestScope] = useState(requestScope);
  if (prevRequestScope !== requestScope) {
    setPrevRequestScope(requestScope);
    setFrozen(null);
    setCursor(null);
    setComplete(null);
    setResults(null);
    setError(null);
    setSearching(false);
  }
  useLayoutEffect(() => {
    cancelPendingRequest();
    // Null is a temporary verification scope: mask results/saves, retain draft.
    // A different confirmed identity clears it without replaying an old URL seed.
    if (preferencesKey) {
      if (lastVerified.current && lastVerified.current !== preferencesKey) resetDraft(false);
      lastVerified.current = preferencesKey;
    }
    return cancelPendingRequest;
  }, [requestScope, preferencesKey, resetDraft, cancelPendingRequest]);
  useEffect(
    () =>
      onSessionExpired(() => {
        invalidate();
        resetDraft(false);
        setSavedState({ key: null, items: [] });
      }),
    [invalidate, resetDraft],
  );

  // Changes to the selected window invalidate its cursor, even while a page is pending.
  // The state resets derive during render; the effect below only cancels the
  // in-flight work.
  const selectedRangeKey =
    scope === "selected" ? `${range?.fromMs ?? "start"}:${range?.toMs ?? "end"}` : null;
  const [prevSelectedRangeKey, setPrevSelectedRangeKey] = useState(selectedRangeKey);
  if (prevSelectedRangeKey !== selectedRangeKey) {
    setPrevSelectedRangeKey(selectedRangeKey);
    if (selectedRangeKey !== null) {
      setFrozen(null);
      setCursor(null);
      setComplete(null);
      setResults(null);
      setError(null);
      setSearching(false);
    }
  }
  useEffect(() => {
    if (scope === "selected") {
      generation.current++;
      abort.current?.abort();
      abort.current = null;
      busy.current = false;
    }
  }, [range?.fromMs, range?.toMs, scope]);
  const fetchPage = (snapshot: { query: string; opts: HistorySearchOpts }, next?: string) => {
    if (busy.current || preferencesKey === null) return;
    busy.current = true;
    const request = generation.current,
      context = requestScope;
    const controller = new AbortController();
    abort.current = controller;
    const valid = () =>
      request === generation.current &&
      latestScope.current === context &&
      fleetServerScope() === server &&
      !controller.signal.aborted;
    setSearching(true);
    setError(null);
    api
      .historySearch(agentId, snapshot.query, { ...snapshot.opts, cursor: next }, controller.signal)
      .then((res) => {
        if (!valid()) return;
        const expected = parseRecallFilters({
          app: snapshot.opts.app,
          app_mode: snapshot.opts.app_mode,
          title: snapshot.opts.title,
          url_host: snapshot.opts.url_host,
          context: snapshot.opts.context,
        });
        if (JSON.stringify(parseRecallFilters(res.filters)) !== JSON.stringify(expected))
          throw new Error("The server searched with different filters. Clear them and try again.");
        const continuation = res.next_cursor ?? null;
        if (res.has_more && !continuation) throw new Error("The search stopped early. Try again.");
        if (continuation && seenCursors.current.has(continuation))
          throw new Error("The search stopped early. Try again.");
        if (continuation) seenCursors.current.add(continuation);
        setResults((previous) =>
          valid()
            ? [
                ...new Map(
                  [...(next ? (previous ?? []) : []), ...res.results].map((hit) => [hit.id, hit]),
                ).values(),
              ]
            : previous,
        );
        setCursor(continuation);
        setComplete(continuation ? false : res.complete);
      })
      .catch((e) => {
        if (valid()) setError(errorText(e));
      })
      .finally(() => {
        if (valid()) {
          busy.current = false;
          setSearching(false);
        }
      });
  };
  let normalized: RecallContextFilters | null = null,
    filterError: string | null = null;
  try {
    normalized = parseRecallFilters(filters);
  } catch (e) {
    filterError = errorText(e);
  }
  const active = normalized ? contextFiltersActive(normalized) : false;
  const effectiveSort = query.trim() ? sort : "newest";
  const filterOpts = (value: RecallContextFilters): Partial<RecallContextFilters> =>
    contextFiltersActive(value) ? { ...value } : {};
  const clearFilters = () => {
    invalidate();
    setFilters({ ...EMPTY_CONTEXT_FILTERS });
    setLinkedError(null);
  };
  const runSearch = (savedSearch?: SavedSearch) => {
    const validSaved = savedSearch ? parseSavedSearch(savedSearch) : null;
    const q = (validSaved?.query ?? query).trim();
    const selected = validSaved?.filters ?? normalized;
    if (!selected || new TextEncoder().encode(q).length > 4096) {
      invalidate();
      setError(filterError ?? "That search is too long");
      return;
    }
    if (!q && !contextFiltersActive(selected)) return;
    let opts: HistorySearchOpts = {
      scope: validSaved?.scope ?? (scope === "retained" ? "retained" : "range"),
      sort: q ? (validSaved?.sort ?? sort) : "newest",
      monitor: validSaved ? validSaved.monitor : searchMonitor,
      limit: 100,
      ...filterOpts(selected),
    };
    if (validSaved?.scope === "range") opts = { ...opts, from: validSaved.from, to: validSaved.to };
    else if (!validSaved && scope !== "retained") {
      const start =
        scope === "selected"
          ? range?.fromMs
          : restoredBounds
            ? Date.parse(restoredBounds.from)
            : deviceTime(from, timezone);
      const end =
        scope === "selected"
          ? range?.toMs
          : restoredBounds
            ? Date.parse(restoredBounds.to)
            : deviceTime(to, timezone);
      if (start == null || end == null || start >= end) {
        invalidate();
        setError("Choose a start and a later end");
        return;
      }
      opts = {
        ...opts,
        from: new Date(start).toISOString(),
        to: new Date(end).toISOString(),
      };
    }
    if (validSaved) {
      setSearchMonitor(validSaved.monitor);
      setQuery(validSaved.query);
      setFilters(validSaved.filters!);
      setSort(validSaved.sort);
      setScope(validSaved.scope === "range" ? "dates" : "retained");
      setRestoredBounds(
        validSaved.scope === "range" ? { from: validSaved.from!, to: validSaved.to! } : null,
      );
      setFrom("");
      setTo("");
    }
    invalidate();
    seenCursors.current.clear();
    setLinkedError(null);
    const snapshot = { query: q, opts: Object.freeze({ ...opts }) };
    setFrozen(snapshot);
    fetchPage(snapshot);
  };
  // This publishes a bookmark to React Router, an external browser system; it
  // does not fetch data or maintain another copy of component-owned state.
  useEffect(() => {
    let restored: SavedSearch | null = null;
    if (normalized && (query.trim() || contextFiltersActive(normalized))) {
      if (scope === "retained")
        restored = {
          query: query.trim(),
          scope: "retained",
          sort: effectiveSort,
          monitor: searchMonitor,
          filters: normalized,
        };
      else {
        const start =
          scope === "selected"
            ? range?.fromMs
            : restoredBounds
              ? Date.parse(restoredBounds.from)
              : deviceTime(from, timezone);
        const end =
          scope === "selected"
            ? range?.toMs
            : restoredBounds
              ? Date.parse(restoredBounds.to)
              : deviceTime(to, timezone);
        if (start != null && end != null && start < end)
          restored = {
            query: query.trim(),
            scope: "range",
            sort: effectiveSort,
            monitor: searchMonitor,
            from: new Date(start).toISOString(),
            to: new Date(end).toISOString(),
            filters: normalized,
          };
      }
    }
    // React Router bookmark synchronization; no parent-owned render state is copied.
    // react-doctor-disable-next-line react-doctor/no-pass-data-to-parent
    publishSearchLocation(restored);
    // Depend on scalar draft identity rather than a newly normalized object.
    // oxlint-disable-next-line react/exhaustive-deps
  }, [
    query,
    filters,
    scope,
    effectiveSort,
    searchMonitor,
    from,
    to,
    timezone,
    range?.fromMs,
    range?.toMs,
    restoredBounds,
  ]);
  const saveSearch = () => {
    if (!preferencesKey || !frozen) return;
    const { query: q, opts } = frozen;
    const item: SavedSearch = {
      query: q,
      scope: opts.scope ?? "retained",
      sort: opts.sort ?? "ranked",
      monitor: opts.monitor ?? null,
      from: opts.from,
      to: opts.to,
      filters: parseRecallFilters({
        app: opts.app,
        app_mode: opts.app_mode,
        title: opts.title,
        url_host: opts.url_host,
        context: opts.context,
      }),
    };
    const next = [item, ...saved.filter((s) => JSON.stringify(s) !== JSON.stringify(item))].slice(
      0,
      100,
    );
    if (writeItems(`${preferencesKey}:searches`, next)) setSaved(next);
    else setError("Couldn’t save the search in this browser");
  };

  return {
    preferencesKey,
    searchMonitor,
    query,
    setQuery,
    invalidate,
    runSearch,
    filterError,
    active,
    results,
    searching,
    error,
    linkedError,
    setLinkedError,
    scope,
    setScope,
    range,
    effectiveSort,
    sort,
    setSort,
    from,
    setFrom,
    to,
    setTo,
    setRestoredBounds,
    timezone,
    saveSearch,
    frozen,
    filters,
    setFilters,
    clearFilters,
    restoredBounds,
    saved,
    setSaved,
    setError,
    cursor,
    complete,
    fetchPage,
  };
}
type SearchModel = ReturnType<typeof useRecallSearchModel>;
type SearchPanelProps = { model: SearchModel; props: SearchSessionProps };

function SearchHit({
  hit: r,
  agentId,
  onSeek,
  timezone,
  showDisplay,
}: {
  hit: ScreenFrameSearchResult;
  agentId: string;
  onSeek: RecallSearchProps["onSeek"];
  timezone: string | null;
  showDisplay: boolean;
}) {
  return (
    <button
      type="button"
      onClick={() => onSeek(r.captured_at, r.monitor, r.id)}
      className="flex min-w-0 flex-1 cursor-pointer items-center gap-4 px-5 py-2.5 text-left outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
    >
      <RecallImage
        src={api.historyBlobUrl(agentId, r.id, RESULT_W)}
        loading="lazy"
        style={{
          flex: "0 0 auto",
          width: "clamp(56px, 20vw, 96px)",
          aspectRatio: "16 / 9",
          objectFit: "cover",
          borderRadius: 6,
        }}
      />
      <span className="flex min-w-0 flex-1 flex-col gap-1">
        <span className="line-clamp-2 text-sm [overflow-wrap:anywhere]">
          {renderSnippet(r.snippet)}
        </span>
        <RecallCaptureContext agentId={agentId} context={r.context} />
      </span>
      <span className="shrink-0 text-right text-sm text-muted-foreground tabular-nums max-sm:hidden">
        {momentIn(timezone, Date.parse(r.captured_at))}
        {showDisplay && Number.isInteger(r.monitor) ? (
          <span className="block">Display {r.monitor + 1}</span>
        ) : null}
      </span>
    </button>
  );
}

/** Lookalike captures taken together read as one result, with the rest a click away. */
function HitGroup({
  hits,
  ...rest
}: { hits: ScreenFrameSearchResult[] } & Omit<Parameters<typeof SearchHit>[0], "hit">) {
  const [open, setOpen] = useState(false);
  const similar = hits.length - 1;
  return (
    <>
      <div className="flex items-center">
        <SearchHit hit={hits[0]} {...rest} />
        {similar > 0 ? (
          <Button
            variant="ghost"
            size="sm"
            className="mr-3 shrink-0 text-muted-foreground"
            aria-expanded={open}
            onClick={() => setOpen((value) => !value)}
          >
            {open ? "Less" : `${similar} more`}
          </Button>
        ) : null}
      </div>
      {open ? hits.slice(1).map((hit) => <SearchHit key={hit.id} hit={hit} {...rest} />) : null}
    </>
  );
}

/** Sits in the page's toolbar row: the box fills what is left, and results wrap onto a full row. */
function SearchPanel({ model, props }: SearchPanelProps) {
  const { filterError, linkedError, clearFilters, error } = model;
  const problem = filterError || linkedError;
  return (
    <>
      <SearchBox model={model} />
      <ActiveFilterChips model={model} />
      {problem || error ? (
        <p role="alert" className="flex w-full items-center gap-2 text-sm text-destructive">
          {problem || error}
          {problem ? (
            <Button variant="ghost" size="sm" onClick={clearFilters}>
              Clear filters
            </Button>
          ) : null}
        </p>
      ) : null}
      <SearchResults model={model} props={props} />
    </>
  );
}

function SearchBox({ model }: { model: SearchModel }) {
  const { preferencesKey, query, setQuery, invalidate, runSearch, filterError, active, searching } =
    model;
  const ready = preferencesKey !== null && !filterError && (query.trim() !== "" || active);
  return (
    <InputGroup className="min-w-0 flex-[1_1_16rem]">
      <InputGroupAddon>{searching ? <Spinner /> : <SearchIcon />}</InputGroupAddon>
      <InputGroupInput
        type="search"
        value={query}
        aria-label="Search text on screen"
        placeholder="Search text on screen"
        onChange={(e) => {
          invalidate();
          setQuery(e.target.value);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter" && ready) runSearch();
        }}
      />
      <InputGroupAddon align="inline-end">
        {ready ? (
          <InputGroupButton onClick={() => runSearch()} disabled={searching}>
            Search
          </InputGroupButton>
        ) : null}
        <SearchFilters model={model} ready={ready} />
      </InputGroupAddon>
    </InputGroup>
  );
}

/** Every narrowing filter in use, removable, so a short result list is never a mystery. */
function ActiveFilterChips({ model }: { model: SearchModel }) {
  const { filters, setFilters, invalidate, active } = model;
  if (!active) return null;
  const change = (next: Partial<RecallContextFilters>) => {
    invalidate();
    setFilters({ ...filters, ...next });
  };
  const chips: { key: string; label: string; onRemove: () => void }[] = [];
  if (filters.app?.trim())
    chips.push({
      key: "app",
      label: filters.app,
      onRemove: () => change({ app: "", app_mode: "exact" }),
    });
  if (filters.title?.trim())
    chips.push({
      key: "title",
      label: `“${filters.title}”`,
      onRemove: () => change({ title: "" }),
    });
  if (filters.url_host?.trim())
    chips.push({
      key: "site",
      label: filters.url_host,
      onRemove: () => change({ url_host: "" }),
    });
  if (filters.context !== "all")
    chips.push({
      key: "context",
      label: filters.context === "known" ? "App known" : "App unknown",
      onRemove: () => change({ context: "all" }),
    });
  return (
    <div className="flex w-full flex-wrap gap-1.5">
      {chips.map((chip) => (
        <Button
          key={chip.key}
          variant="secondary"
          size="sm"
          className="max-w-60"
          onClick={chip.onRemove}
          aria-label={`Remove filter: ${chip.label}`}
        >
          <span className="truncate">{chip.label}</span>
          <X />
        </Button>
      ))}
    </div>
  );
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <span aria-hidden="true" className="text-xs text-muted-foreground">
        {label}
      </span>
      {children}
    </div>
  );
}

function Choice<T extends string>({
  label,
  value,
  options,
  disabled,
  onChange,
}: {
  label: string;
  value: T;
  options: { value: T; label: string }[];
  disabled?: boolean;
  onChange: (value: T) => void;
}) {
  return (
    <Field label={label}>
      <Select
        value={value}
        disabled={disabled}
        onValueChange={(next) => {
          if (next) onChange(next as T);
        }}
      >
        <SelectTrigger aria-label={label} className="w-full">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {options.map((option) => (
            <SelectItem key={option.value} value={option.value}>
              {option.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );
}

function SearchFilters({ model, ready }: { model: SearchModel; ready: boolean }) {
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  const { active, scope, runSearch } = model;
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <InputGroupButton
            size="icon-sm"
            aria-label="Search filters"
            title="Filters"
            className={active || scope !== "retained" ? "text-primary" : undefined}
          />
        }
      >
        <SlidersHorizontal />
      </PopoverTrigger>
      <PopoverContent
        align="end"
        className="max-h-[80dvh] w-[min(92vw,24rem)] gap-4 overflow-y-auto p-4"
      >
        <ScopeFields model={model} />
        <ForegroundFields model={model} />
        <Button
          disabled={!ready}
          onClick={() => {
            runSearch();
            close();
          }}
        >
          Search
        </Button>
        <SavedSearches model={model} onRun={close} />
      </PopoverContent>
    </Popover>
  );
}

function ScopeFields({ model }: { model: SearchModel }) {
  const { scope, setScope, effectiveSort, query, invalidate, setSort, restoredBounds } = model;
  const { from, setFrom, to, setTo, setRestoredBounds, timezone } = model;
  const setBound = (set: (value: string) => void) => (event: ChangeEvent<HTMLInputElement>) => {
    invalidate();
    set(event.target.value);
    setRestoredBounds(null);
  };
  return (
    <div className="grid grid-cols-2 gap-3">
      <Choice
        label="When"
        value={scope}
        options={[
          { value: "retained", label: "Any time" },
          { value: "selected", label: "Time shown" },
          { value: "dates", label: "Custom" },
        ]}
        onChange={(value) => {
          invalidate();
          setScope(value);
        }}
      />
      <Choice
        label="Order"
        value={effectiveSort}
        disabled={!query.trim()}
        options={[
          { value: "ranked", label: "Best match" },
          { value: "newest", label: "Newest" },
        ]}
        onChange={(value) => {
          invalidate();
          setSort(value);
        }}
      />
      {scope === "dates" ? (
        <>
          <Field label="From">
            <Input
              type="datetime-local"
              aria-label="From"
              value={from}
              onChange={setBound(setFrom)}
            />
          </Field>
          <Field label="To">
            <Input type="datetime-local" aria-label="To" value={to} onChange={setBound(setTo)} />
          </Field>
          {restoredBounds ? (
            <p className="col-span-2 text-sm text-muted-foreground">
              {boundsText(restoredBounds, timezone)}
            </p>
          ) : null}
        </>
      ) : null}
    </div>
  );
}

function boundsText(bounds: { from: string; to: string }, timezone: string | null) {
  return `${momentIn(timezone, Date.parse(bounds.from))} to ${momentIn(timezone, Date.parse(bounds.to))}`;
}

function ForegroundFields({ model }: { model: SearchModel }) {
  const { filters, invalidate, setFilters } = model;
  const change = (next: Partial<RecallContextFilters>) => {
    invalidate();
    setFilters({ ...filters, ...next });
  };
  const app = filters.app ?? "";
  return (
    <div className="grid grid-cols-2 gap-3 border-t border-border/50 pt-4">
      <Field label="App">
        <Input
          aria-label="App"
          value={app}
          maxLength={256}
          placeholder="chrome.exe"
          onChange={(e) =>
            change({
              app: e.target.value,
              app_mode: e.target.value.trim() ? filters.app_mode : "exact",
            })
          }
        />
      </Field>
      <Choice
        label="App name"
        value={filters.app_mode}
        disabled={!app.trim()}
        options={[
          { value: "exact", label: "Is exactly" },
          { value: "prefix", label: "Starts with" },
        ]}
        onChange={(value) => change({ app_mode: value })}
      />
      <Field label="Window title">
        <Input
          aria-label="Window title"
          value={filters.title ?? ""}
          maxLength={1024}
          onChange={(e) => change({ title: e.target.value })}
        />
      </Field>
      <Field label="Website">
        <Input
          aria-label="Website"
          value={filters.url_host ?? ""}
          maxLength={253}
          placeholder="docs.example.com"
          onChange={(e) => change({ url_host: e.target.value })}
        />
      </Field>
      <Choice
        label="Captures"
        value={filters.context}
        options={[
          { value: "all", label: "All" },
          { value: "known", label: "App known" },
          { value: "unknown", label: "App unknown" },
        ]}
        onChange={(value) => change({ context: value })}
      />
    </div>
  );
}

/** What a saved search covers beyond its words, when it covers less than everything. */
function savedDetail(item: SavedSearch, timezone: string | null): string {
  return [
    item.filters?.app,
    item.filters?.title,
    item.filters?.url_host,
    item.scope === "range" && item.from && item.to
      ? boundsText({ from: item.from, to: item.to }, timezone)
      : null,
  ]
    .filter(Boolean)
    .join(", ");
}

function SavedSearches({ model, onRun }: { model: SearchModel; onRun: () => void }) {
  const { saved, setQuery, runSearch, preferencesKey, setSaved, setError, timezone } = model;
  if (saved.length === 0) return null;
  return (
    <div className="flex flex-col gap-1 border-t border-border/50 pt-4">
      <span className="text-xs text-muted-foreground">Saved</span>
      {saved.map((item, i) => {
        const detail = savedDetail(item, timezone);
        const name = item.query || detail || "Any text";
        return (
          <div key={JSON.stringify(item)} className="flex items-center gap-1">
            <Button
              variant="ghost"
              className="min-w-0 flex-1 justify-start gap-2 px-2"
              title={detail || undefined}
              onClick={() => {
                setQuery(item.query);
                runSearch(item);
                onRun();
              }}
            >
              <span className="truncate">{name}</span>
              {item.query && detail ? (
                <span className="truncate font-normal text-muted-foreground">{detail}</span>
              ) : null}
            </Button>
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label={`Remove saved search: ${name}`}
              onClick={() => {
                const next = saved.filter((_, j) => i !== j);
                if (preferencesKey && writeItems(`${preferencesKey}:searches`, next))
                  setSaved(next);
                else setError("Couldn’t remove the saved search");
              }}
            >
              <X />
            </Button>
          </div>
        );
      })}
    </div>
  );
}

function SearchResults({ model, props }: SearchPanelProps) {
  const { results, searching, timezone, searchMonitor, cursor, complete, frozen } = model;
  const { fetchPage, preferencesKey, saveSearch, invalidate, setQuery } = model;
  const { agentId, onSeek } = props;
  if (results === null) return null;
  return (
    <SectionCard
      className="w-full"
      title={frozen?.query ? `“${frozen.query}”` : "Matches"}
      count={results.length}
      rows
      bodyClassName="max-h-[min(26rem,55dvh)] overflow-y-auto"
      action={
        <>
          <Button
            variant="ghost"
            size="sm"
            onClick={saveSearch}
            disabled={!preferencesKey || !frozen || searching}
          >
            Save search
          </Button>
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label="Close results"
            onClick={() => {
              invalidate();
              setQuery("");
            }}
          >
            <X />
          </Button>
        </>
      }
    >
      {results.length === 0 ? <SectionEmpty>Nothing found</SectionEmpty> : null}
      {groupSearchHits(results).map((hits) => (
        <HitGroup
          key={`${agentId}:${hits[0].id}`}
          hits={hits}
          agentId={agentId}
          onSeek={onSeek}
          timezone={timezone}
          showDisplay={searchMonitor == null}
        />
      ))}
      {cursor && frozen ? (
        <button
          type="button"
          disabled={searching}
          onClick={() => fetchPage(frozen, cursor)}
          className="h-11 w-full cursor-pointer text-sm text-muted-foreground outline-none hover:bg-muted/40 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
        >
          {searching ? "Loading…" : "Load more"}
        </button>
      ) : null}
      {complete === false && !cursor ? (
        <SectionEmpty>Some matches may be missing</SectionEmpty>
      ) : null}
    </SectionCard>
  );
}

function useRecallSearchDraft({
  initialSearch,
  initialSearchError,
  monitor,
}: Pick<RecallSearchProps, "initialSearch" | "initialSearchError" | "monitor">) {
  const seedRef = useRef({ initialSearch, initialSearchError });
  const seed = initialSearch ? parseSavedSearch(initialSearch) : null;
  const monitorRef = useRef(monitor);
  const [searchMonitor, setSearchMonitor] = useState<number | null>(seed ? seed.monitor : monitor);
  const [query, setQuery] = useState(seed?.query ?? "");
  const [filters, setFilters] = useState<RecallContextFilters>(
    seed?.filters ?? { ...EMPTY_CONTEXT_FILTERS },
  );
  const [restoredBounds, setRestoredBounds] = useState<{
    from: string;
    to: string;
  } | null>(seed?.scope === "range" ? { from: seed.from!, to: seed.to! } : null);
  const [linkedError, setLinkedError] = useState(initialSearchError ?? null);
  const [scope, setScope] = useState<"retained" | "selected" | "dates">(
    seed?.scope === "range" ? "dates" : "retained",
  );
  const [sort, setSort] = useState<"ranked" | "newest">(seed?.sort ?? "ranked");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  useLayoutEffect(() => {
    seedRef.current = { initialSearch, initialSearchError };
    monitorRef.current = monitor;
  });
  const resetDraft = useCallback((restore: boolean) => {
    const initial = seedRef.current;
    const restored =
      restore && initial.initialSearch ? parseSavedSearch(initial.initialSearch) : null;
    setSearchMonitor(restored ? restored.monitor : monitorRef.current);
    setQuery(restored?.query ?? "");
    setFilters(restored?.filters ?? { ...EMPTY_CONTEXT_FILTERS });
    setSort(restored?.sort ?? "ranked");
    setScope(restored?.scope === "range" ? "dates" : "retained");
    setRestoredBounds(
      restored?.scope === "range" ? { from: restored.from!, to: restored.to! } : null,
    );
    setFrom("");
    setTo("");
    setLinkedError(restore ? (initial.initialSearchError ?? null) : null);
  }, []);
  return {
    searchMonitor,
    setSearchMonitor,
    query,
    setQuery,
    filters,
    setFilters,
    restoredBounds,
    setRestoredBounds,
    linkedError,
    setLinkedError,
    scope,
    setScope,
    sort,
    setSort,
    from,
    setFrom,
    to,
    setTo,
    resetDraft,
  };
}
