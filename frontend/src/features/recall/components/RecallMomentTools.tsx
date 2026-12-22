import { useEffect, useRef, useState } from "react";
import { Bookmark as BookmarkIcon, BookmarkPlus, Clock, Link2, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { Popover, PopoverContent, PopoverTrigger } from "@vantyr/ui/components/popover";
import { api } from "@/api";
import type { ScreenFrame } from "@/api/types";
import { notify } from "@/app/providers/notifications";
import { recallPageHref } from "@/features/recall/lib/recallUrl";
import {
  deviceTime,
  readItems,
  writeItems,
  type Bookmark,
  type SavedSearch,
} from "@/features/recall/lib/recallRetrieval";
import { momentIn } from "@/features/recall/lib/recallFormat";
import { copyToClipboard } from "@/lib/utils";

type DisplayedFrame = Pick<ScreenFrame, "id" | "captured_at" | "monitor"> | null;

interface MomentToolsProps {
  agentId: string;
  timezone: string | null;
  atMs: number;
  monitor: number | null;
  displayedFrame: DisplayedFrame;
  preferencesKey: string | null;
  search?: SavedSearch | null;
  onSeek: (iso: string) => void;
  onRange: (range: { fromMs: number; toMs: number }) => void;
  onMonitor: (monitor: number | null) => void;
}

/** What you do with a moment: go to one, link to it, or keep it. */
export function RecallMomentTools(props: MomentToolsProps) {
  const { agentId, timezone, atMs, monitor, displayedFrame, search } = props;
  const copy = async () => {
    // A frame can precede the playhead or belong to one display in an all-display view, so the
    // link carries the displayed capture's own coordinates.
    const url = new URL(
      recallPageHref(agentId, {
        at: displayedFrame?.captured_at ?? new Date(atMs).toISOString(),
        monitor: displayedFrame?.monitor ?? monitor,
        search,
      }),
      location.origin,
    ).href;
    if (await copyToClipboard(url)) notify.success("Link copied");
    else notify.error("Couldn’t copy the link", url);
  };
  return (
    <>
      <GoToTime timezone={timezone} onSeek={props.onSeek} onRange={props.onRange} />
      <Bookmarks {...props} />
      <Button
        variant="ghost"
        size="icon"
        aria-label="Copy a link to this moment"
        title="Copy link"
        onClick={() => void copy()}
      >
        <Link2 />
      </Button>
    </>
  );
}

function GoToTime({
  timezone,
  onSeek,
  onRange,
}: Pick<MomentToolsProps, "timezone" | "onSeek" | "onRange">) {
  const [open, setOpen] = useState(false);
  const [at, setAt] = useState("");
  const [until, setUntil] = useState("");
  const [invalid, setInvalid] = useState(false);
  const go = () => {
    const start = deviceTime(at, timezone);
    const end = until ? deviceTime(until, timezone) : null;
    if (start == null || (until && (end == null || end <= start))) {
      setInvalid(true);
      return;
    }
    if (end == null) onSeek(new Date(start).toISOString());
    else onRange({ fromMs: start, toMs: end });
    setInvalid(false);
    setOpen(false);
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <Button variant="ghost" size="icon" aria-label="Go to a time" title="Go to a time" />
        }
      >
        <Clock />
      </PopoverTrigger>
      <PopoverContent align="end" className="w-72 p-3">
        <form
          className="flex flex-col gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            go();
          }}
        >
          <TimeField label="Go to" value={at} onChange={setAt} />
          <TimeField label="Until (optional)" value={until} onChange={setUntil} />
          {invalid ? (
            <p role="alert" className="text-sm text-destructive">
              {until ? "Choose an end after the start" : "That time doesn’t exist on this device"}
            </p>
          ) : null}
          <Button type="submit" disabled={!at || !timezone}>
            Go
          </Button>
        </form>
      </PopoverContent>
    </Popover>
  );
}

function TimeField({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <label className="flex flex-col gap-1.5 text-xs text-muted-foreground">
      {label}
      <Input
        type="datetime-local"
        value={value}
        className="text-foreground"
        onChange={(event) => onChange(event.target.value)}
      />
    </label>
  );
}

function readBookmarks(preferencesKey: string | null): Bookmark[] {
  if (!preferencesKey) return [];
  return readItems<Bookmark>(`${preferencesKey}:bookmarks`).filter(
    (b) =>
      b != null &&
      typeof b.id === "string" &&
      typeof b.note === "string" &&
      Number.isFinite(Date.parse(b.at)) &&
      Number.isSafeInteger(b.frameId) &&
      (b.monitor == null || Number.isSafeInteger(b.monitor)),
  );
}

/** Bookmarks belong to this server/user/device scope in this browser; a new scope reloads them. */
function useBookmarks(preferencesKey: string | null) {
  const [state, setState] = useState(() => ({
    key: preferencesKey,
    items: readBookmarks(preferencesKey),
  }));
  if (state.key !== preferencesKey)
    setState({ key: preferencesKey, items: readBookmarks(preferencesKey) });
  const save = (items: Bookmark[]) => {
    if (!preferencesKey || !writeItems(`${preferencesKey}:bookmarks`, items)) {
      notify.error("Couldn’t save the bookmark", "This browser isn’t keeping data for the site.");
      return;
    }
    setState({ key: preferencesKey, items });
  };
  return { bookmarks: state.items, save };
}

function Bookmarks({
  agentId,
  timezone,
  displayedFrame,
  preferencesKey,
  onSeek,
  onMonitor,
}: MomentToolsProps) {
  const [open, setOpen] = useState(false);
  const { bookmarks, save } = useBookmarks(preferencesKey);
  // Counts requests, so an answer that comes back after moving on is ignored.
  const request = useRef(0);
  useEffect(
    () => () => {
      request.current++;
    },
    [preferencesKey, agentId],
  );
  const frameKey = displayedFrame ? `${displayedFrame.id}:${displayedFrame.monitor}` : null;
  const kept = bookmarks.some((b) => b.id === frameKey);
  const add = () => {
    if (!displayedFrame || !frameKey) return;
    const { id: frameId, captured_at: at, monitor } = displayedFrame;
    save([{ id: frameKey, at, frameId, monitor, note: "" }, ...bookmarks].slice(0, 100));
  };
  const show = async (bookmark: Bookmark) => {
    const token = ++request.current;
    try {
      const { frame } = await api.historyFrameAt(agentId, bookmark.at, bookmark.monitor);
      if (token !== request.current) return;
      if (frame?.id !== bookmark.frameId) {
        notify.error("That recording is gone", "It has expired. Your note is still here.");
        return;
      }
      setOpen(false);
      onMonitor(bookmark.monitor);
      onSeek(bookmark.at);
    } catch {
      if (token === request.current) notify.error("Couldn’t open the bookmark");
    }
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={<Button variant="ghost" size="icon" aria-label="Bookmarks" title="Bookmarks" />}
      >
        <BookmarkIcon className={kept ? "fill-primary text-primary" : undefined} />
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80 gap-3 p-3">
        <Button
          variant="secondary"
          disabled={!preferencesKey || !displayedFrame || kept}
          onClick={add}
        >
          <BookmarkPlus />
          {kept ? "Bookmarked" : "Bookmark this moment"}
        </Button>
        {bookmarks.length > 0 ? (
          <ul
            aria-label="Bookmarks"
            className="-mx-1 flex max-h-72 flex-col gap-2 overflow-y-auto px-1"
          >
            {bookmarks.map((b) => (
              <li key={b.id} className="flex flex-col gap-1">
                <div className="flex items-center gap-1">
                  <Button
                    variant="ghost"
                    size="sm"
                    className="min-w-0 flex-1 justify-start px-2"
                    onClick={() => void show(b)}
                  >
                    <span className="truncate">{momentIn(timezone, Date.parse(b.at))}</span>
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label="Remove bookmark"
                    onClick={() => save(bookmarks.filter((item) => item.id !== b.id))}
                  >
                    <X />
                  </Button>
                </div>
                <Input
                  value={b.note}
                  maxLength={2000}
                  placeholder="Add a note"
                  aria-label={`Note for ${momentIn(timezone, Date.parse(b.at))}`}
                  onChange={(event) =>
                    save(
                      bookmarks.map((item) =>
                        item.id === b.id ? { ...item, note: event.target.value } : item,
                      ),
                    )
                  }
                />
              </li>
            ))}
          </ul>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}
