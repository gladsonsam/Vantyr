import { RecallCaptureContext } from "./RecallCaptureContext";
import {
  useCallback,
  useEffect,
  useEffectEvent,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from "react";
import { Maximize, Pause, Play, SkipBack, SkipForward, TextSelect } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { api } from "@/api";
import type { ActivityPoint, HistoryMonitor, OcrWord, ScreenFrame } from "@/api/types";
import { RecallFilmstrip } from "./RecallFilmstrip";
import { advancePlayhead, frameIndexAt, GAP_MS } from "@/features/recall/lib/recallPlayback";
import { RecallScrubber } from "./RecallScrubber";
import { momentIn, timeIn, zoneNote } from "@/features/recall/lib/recallFormat";

/** Playback speeds: seconds of history per second of watching, not a frame cadence. */
const SPEEDS = [
  { value: "1m", label: "Slow", title: "A minute of history per second", rate: 60 },
  { value: "5m", label: "Normal", title: "5 minutes of history per second", rate: 300 },
  { value: "30m", label: "Fast", title: "30 minutes of history per second", rate: 1800 },
];

/** Playback tick. Fixed and short; the *rate* decides how much history each tick covers. */
const TICK_MS = 100;

/**
 * Floor on how long the playhead lingers past a frame before an idle gap is
 * skipped. Scaled by the current rate so gap-skipping means the same thing at every
 * speed — a fixed threshold would make the fastest rate skip constantly.
 */
const MIN_HOLD_MS = 30_000;

interface RecallPlayerProps {
  agentId: string;
  frames: ScreenFrame[];
  /** The window `frames` covers, in epoch ms. */
  fromMs: number;
  toMs: number;
  playheadMs: number;
  onSeek: (ms: number) => void;
  loading: boolean;
  activity: { points: ActivityPoint[]; bucketSecs: number } | null;
  timezone: string | null;
  /** Displays recorded in this range; a picker only appears when there are several. */
  monitors: HistoryMonitor[];
  monitor: number | null;
  onMonitorChange: (monitor: number) => void;
  /** Rendered when the range holds no frames at all. */
  emptyMessage?: string;
  /** A clicked hit may share time/monitor with another keyframe. */
  selectedFrameId?: number | null;
  /** Actions on the moment shown: go to a time, bookmark, link. */
  tools?: ReactNode;
}

/**
 * Recall DVR player: stage, selectable-text overlay, time-based transport.
 *
 * The playhead is real time and lives in the parent, so search hits, day segments
 * and highlights can all seek it and every timeline in the view agrees on where
 * "now" is.
 */
export function RecallPlayer({
  agentId,
  frames,
  fromMs,
  toMs,
  playheadMs,
  onSeek,
  loading,
  activity,
  timezone,
  monitors,
  monitor,
  onMonitorChange,
  emptyMessage,
  selectedFrameId,
  tools,
}: RecallPlayerProps) {
  const [playing, setPlaying] = useState(false);
  const [speedId, setSpeedId] = useState("5m");
  const [showText, setShowText] = useState(false);
  const stageRef = useRef<HTMLDivElement | null>(null);

  const rate = useMemo(() => SPEEDS.find((s) => s.value === speedId)?.rate ?? 300, [speedId]);

  /** Frame timestamps, cached: every seek and every playback tick binary-searches them. */
  const times = useMemo(() => frames.map((f) => new Date(f.captured_at).getTime()), [frames]);

  const indexAt = useCallback((ms: number) => frameIndexAt(times, ms), [times]);

  const index = selectedPlaybackIndex(frames, selectedFrameId, playheadMs, indexAt);
  const current: ScreenFrame | undefined = index >= 0 ? frames[index] : undefined;

  const blobUrl = useMemo(
    () => (current ? api.historyBlobUrl(agentId, current.id) : null),
    [agentId, current],
  );

  // ── Playback ────────────────────────────────────────────────────────────────
  // Advance the playhead in real time and skip idle gaps, rather than stepping one
  // frame per tick. The tick effect event reads the latest playhead without
  // tearing down and rebuilding the interval on every tick.
  usePlaybackTicker({
    playing,
    loading,
    times,
    rate,
    toMs,
    playheadMs,
    onSeek,
    onEnded: () => setPlaying(false),
  });

  const togglePlay = useCallback(() => {
    if (frames.length === 0) return;
    // Restart from the first frame when parked at the end.
    if (!playing && playheadMs >= times[times.length - 1]) onSeek(times[0]);
    setPlaying((p) => !p);
  }, [frames.length, playing, playheadMs, times, onSeek]);

  const step = useCallback(
    (delta: number) => {
      if (times.length === 0) return;
      setPlaying(false);
      const i = indexAt(playheadMs);
      const next = Math.min(times.length - 1, Math.max(0, (i < 0 ? 0 : i) + delta));
      onSeek(times[next]);
    },
    [times, indexAt, playheadMs, onSeek],
  );

  const nudge = useCallback(
    (deltaMs: number) => {
      setPlaying(false);
      onSeek(Math.min(toMs, Math.max(fromMs, playheadMs + deltaMs)));
    },
    [playheadMs, fromMs, toMs, onSeek],
  );

  const toggleFullscreen = useCallback(() => {
    const el = stageRef.current;
    if (!el) return;
    if (document.fullscreenElement) void document.exitFullscreen();
    else void el.requestFullscreen?.();
  }, []);

  usePlaybackShortcuts({
    togglePlay,
    step,
    nudge,
    toggleFullscreen,
    toggleText: () => setShowText((value) => !value),
  });

  // Stop playing when the loaded window changes under us (range switch, monitor
  // switch, jump-to-search-hit) — resuming into unrelated frames is disorienting.
  const [prevWindow, setPrevWindow] = useState({
    fromMs,
    toMs,
    monitor,
    agentId,
  });
  if (
    prevWindow.fromMs !== fromMs ||
    prevWindow.toMs !== toMs ||
    prevWindow.monitor !== monitor ||
    prevWindow.agentId !== agentId
  ) {
    setPrevWindow({ fromMs, toMs, monitor, agentId });
    setPlaying(false);
    setShowText(false);
  }

  useDecodeAhead({
    agentId,
    frames,
    index,
    playing,
    rate,
    monitor,
    fromMs,
    toMs,
  });

  const controlsDisabled = loading || frames.length === 0;
  const seek = (ms: number) => {
    setPlaying(false);
    onSeek(ms);
  };

  return (
    <section
      aria-label="Player"
      className="overflow-hidden rounded-xl border border-border/70 bg-card/40"
    >
      <RecallPlayerStage
        agentId={agentId}
        current={current}
        blobUrl={blobUrl}
        loading={loading}
        playing={playing}
        showText={showText}
        stageRef={stageRef}
        timezone={timezone}
        playheadMs={playheadMs}
        emptyMessage={emptyMessage}
      />

      <div className="flex min-w-0 flex-col gap-3 px-4 py-3">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <Transport
            playing={playing}
            disabled={controlsDisabled}
            onTogglePlay={togglePlay}
            onStep={step}
          />
          <div className="flex min-w-0 flex-1 basis-60 items-center gap-4">
            <PlaybackClock
              current={current}
              loading={loading}
              timezone={timezone}
              playheadMs={playheadMs}
            />
            {current && !loading ? (
              <RecallCaptureContext agentId={agentId} context={current.context} />
            ) : null}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {monitors.length > 1 ? (
              <SegmentToggle
                label="Display"
                value={String(monitor ?? "")}
                onChange={(value) => onMonitorChange(Number(value))}
                options={monitors.map((m) => ({
                  value: String(m.monitor),
                  label: `Display ${m.monitor + 1}`,
                }))}
              />
            ) : null}
            <SegmentToggle
              label="Playback speed"
              value={speedId}
              onChange={setSpeedId}
              options={SPEEDS}
            />
            <div className="flex items-center">
              {tools}
              <ViewTools
                canSelectText={Boolean(current?.has_ocr)}
                showText={showText}
                onToggleText={() => setShowText((v) => !v)}
                onFullscreen={toggleFullscreen}
              />
            </div>
          </div>
        </div>

        <RecallScrubber
          agentId={agentId}
          frames={frames}
          fromMs={fromMs}
          toMs={toMs}
          playheadMs={playheadMs}
          onSeek={seek}
          activity={activity}
          timezone={timezone}
          disabled={controlsDisabled}
        />

        <RecallFilmstrip
          agentId={agentId}
          frames={frames}
          playheadMs={playheadMs}
          onSeek={seek}
          timezone={timezone}
        />
      </div>
    </section>
  );
}

function Transport({
  playing,
  disabled,
  onTogglePlay,
  onStep,
}: {
  playing: boolean;
  disabled: boolean;
  onTogglePlay: () => void;
  onStep: (delta: number) => void;
}) {
  return (
    <div className="flex items-center gap-1">
      <Button
        variant="ghost"
        size="icon"
        onClick={() => onStep(-1)}
        disabled={disabled}
        aria-label="Previous capture"
        title="Previous (←)"
      >
        <SkipBack />
      </Button>
      <Button
        size="icon-lg"
        className="rounded-full"
        onClick={onTogglePlay}
        disabled={disabled}
        aria-label={playing ? "Pause" : "Play"}
        title={playing ? "Pause (space)" : "Play (space)"}
      >
        {playing ? <Pause /> : <Play />}
      </Button>
      <Button
        variant="ghost"
        size="icon"
        onClick={() => onStep(1)}
        disabled={disabled}
        aria-label="Next capture"
        title="Next (→)"
      >
        <SkipForward />
      </Button>
    </div>
  );
}

function ViewTools({
  canSelectText,
  showText,
  onToggleText,
  onFullscreen,
}: {
  canSelectText: boolean;
  showText: boolean;
  onToggleText: () => void;
  onFullscreen: () => void;
}) {
  return (
    <>
      <Button
        variant={showText ? "secondary" : "ghost"}
        size="icon"
        onClick={onToggleText}
        disabled={!canSelectText}
        aria-pressed={showText}
        aria-label="Select text"
        title={canSelectText ? "Select text (T)" : "No text on this capture"}
      >
        <TextSelect />
      </Button>
      <Button
        variant="ghost"
        size="icon"
        onClick={onFullscreen}
        aria-label="Full screen"
        title="Full screen (F)"
      >
        <Maximize />
      </Button>
    </>
  );
}

function usePlaybackShortcuts({
  togglePlay,
  step,
  nudge,
  toggleFullscreen,
  toggleText,
}: {
  togglePlay: () => void;
  step: (delta: number) => void;
  nudge: (delta: number) => void;
  toggleFullscreen: () => void;
  toggleText: () => void;
}) {
  const handleKey = useEffectEvent((e: KeyboardEvent) => {
    const el = e.target as HTMLElement | null;
    const tag = el?.tagName;
    if (
      tag === "INPUT" ||
      tag === "TEXTAREA" ||
      tag === "SELECT" ||
      tag === "BUTTON" ||
      el?.getAttribute("role") === "slider" ||
      el?.isContentEditable
    ) {
      return;
    }
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    switch (e.key) {
      case " ":
        e.preventDefault();
        togglePlay();
        break;
      case "ArrowLeft":
        e.preventDefault();
        step(-1);
        break;
      case "ArrowRight":
        e.preventDefault();
        step(1);
        break;
      case "j":
        nudge(-60_000);
        break;
      case "l":
        nudge(60_000);
        break;
      case "f":
        toggleFullscreen();
        break;
      case "t":
        toggleText();
        break;
      default:
        break;
    }
  });
  useEffect(() => {
    const listener = (event: KeyboardEvent) => handleKey(event);
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);
}

function usePlaybackTicker({
  playing,
  loading,
  times,
  rate,
  toMs,
  playheadMs,
  onSeek,
  onEnded,
}: {
  playing: boolean;
  loading: boolean;
  times: number[];
  rate: number;
  toMs: number;
  playheadMs: number;
  onSeek: (time: number) => void;
  onEnded: () => void;
}) {
  const tick = useEffectEvent(() => {
    const perTick = TICK_MS * rate;
    const next = advancePlayhead({
      times,
      playheadMs,
      perTickMs: perTick,
      holdMs: Math.max(perTick * 1.5, MIN_HOLD_MS),
      toMs,
    });
    if (next.ended) onEnded();
    onSeek(next.playheadMs);
  });
  useEffect(() => {
    if (!playing || loading || times.length === 0) return;
    const timer = setInterval(() => tick(), TICK_MS);
    return () => clearInterval(timer);
  }, [playing, loading, times.length]);
}

interface PlayerStageProps {
  agentId: string;
  current: ScreenFrame | undefined;
  blobUrl: string | null;
  loading: boolean;
  playing: boolean;
  showText: boolean;
  stageRef: RefObject<HTMLDivElement | null>;
  timezone: string | null;
  playheadMs: number;
  emptyMessage?: string;
}
function RecallPlayerStage({
  agentId,
  current,
  blobUrl,
  loading,
  playing,
  showText,
  stageRef,
  timezone,
  playheadMs,
  emptyMessage,
}: PlayerStageProps) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  const [readyUrl, setReadyUrl] = useState<string | null>(null);
  const [imgHeight, setImgHeight] = useState(0);
  const imgRef = useRef<HTMLImageElement | null>(null);
  const { words, setWords } = useFrameTextWords({
    agentId,
    current,
    loading,
    playing,
    showText,
  });

  // Track the image's rendered height so overlay glyphs scale with it (window
  // resize, sidebar collapse, letterboxing changes).
  useEffect(() => {
    const el = imgRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setImgHeight(el.clientHeight));
    ro.observe(el);
    setImgHeight(el.clientHeight);
    return () => ro.disconnect();
  }, [blobUrl, showText]);

  return (
    <div className="bg-black">
      {/* As wide as the page, but never so tall that the timeline under it leaves the screen. */}
      <div
        ref={stageRef}
        data-stage=""
        className="relative mx-auto flex aspect-video items-center justify-center bg-black"
        style={{ width: "min(100%, max(20rem, calc((100dvh - 25rem) * 16 / 9)))" }}
      >
        {loading ? (
          <Spinner className="size-8" aria-label="Loading screen history" />
        ) : blobUrl && failedUrl === blobUrl ? (
          <p className="px-4 text-center text-sm text-muted-foreground">
            Couldn’t load this capture
          </p>
        ) : blobUrl ? (
          // The wrapper shrink-wraps the letterboxed image so the word overlay
          // shares its exact box — percentage coordinates then line up with the
          // pixels regardless of how the 16:9 stage letterboxes the frame.
          <div
            style={{
              position: "relative",
              display: "inline-block",
              maxWidth: "100%",
              maxHeight: "100%",
            }}
          >
            <img
              key={blobUrl}
              ref={imgRef}
              src={blobUrl}
              alt={`Screen at ${current?.captured_at ?? ""}`}
              onLoad={(e) => {
                setReadyUrl(blobUrl);
                setImgHeight(e.currentTarget.clientHeight);
              }}
              onError={() => {
                setFailedUrl(blobUrl);
                setWords([]);
              }}
              style={{
                display: "block",
                maxWidth: "100%",
                maxHeight: "100%",
                objectFit: "contain",
              }}
            />
            {showText && readyUrl === blobUrl && words.length > 0 && (
              <div
                // Transparent, selectable text laid over the screenshot: drag to
                // select and copy text off a screen from weeks ago. Each span is
                // scaled to fill its box so selection highlights land on the
                // actual glyphs rather than floating above them.
                style={{
                  position: "absolute",
                  inset: 0,
                  cursor: "text",
                  userSelect: "text",
                }}
              >
                {words.map((w) => (
                  <span
                    key={`${w.x}:${w.y}:${w.w}:${w.h}:${w.t}`}
                    style={{
                      position: "absolute",
                      left: `${w.x * 100}%`,
                      top: `${w.y * 100}%`,
                      width: `${w.w * 100}%`,
                      height: `${w.h * 100}%`,
                      // Absolute px from the box height and the image's rendered
                      // height — a percentage font-size would resolve against the
                      // parent's font, not the box, and glyphs would drift out of
                      // alignment with the pixels underneath.
                      fontSize: `${Math.max(1, w.h * imgHeight)}px`,
                      lineHeight: 1,
                      color: "transparent",
                      whiteSpace: "pre",
                      overflow: "hidden",
                    }}
                  >
                    {w.t}{" "}
                  </span>
                ))}
              </div>
            )}
          </div>
        ) : (
          <p className="px-4 py-10 text-center text-sm text-muted-foreground">
            {emptyMessage ?? "Nothing recorded in this time."}
          </p>
        )}

        {/* The controls are out of sight in full screen, so the time moves onto the picture. */}
        <div className="pointer-events-none absolute bottom-3 left-3 hidden rounded-lg bg-black/60 px-3 py-1.5 [[data-stage]:fullscreen_&]:block">
          <PlaybackClock
            current={current}
            loading={loading}
            timezone={timezone}
            playheadMs={playheadMs}
          />
        </div>
      </div>
    </div>
  );
}

/** When the capture on screen was taken, or that nothing was recorded where the playhead is. */
function PlaybackClock({
  current,
  loading,
  timezone,
  playheadMs,
}: Pick<PlayerStageProps, "current" | "loading" | "timezone" | "playheadMs">) {
  if (!current || loading) return null;
  const at = Date.parse(current.captured_at);
  const zone = zoneNote(timezone, at);
  return (
    <span className="flex shrink-0 items-baseline gap-2 text-sm font-medium tabular-nums">
      {momentIn(timezone, at, true)}
      {zone ? <span className="font-normal text-muted-foreground">{zone}</span> : null}
      {Math.abs(playheadMs - at) > GAP_MS ? (
        <span className="font-normal text-muted-foreground">
          Nothing at {timeIn(timezone, new Date(playheadMs).toISOString())}
        </span>
      ) : null}
    </span>
  );
}

function useDecodeAhead({
  agentId,
  frames,
  index,
  playing,
  rate,
  monitor,
  fromMs,
  toMs,
}: Pick<RecallPlayerProps, "agentId" | "frames" | "monitor" | "fromMs" | "toMs"> & {
  index: number;
  playing: boolean;
  rate: number;
}) {
  // ── Decode-ahead ────────────────────────────────────────────────────────────
  // Each frame is a separate HTTP fetch, so at speed playback outruns the network
  // and stutters. Warm the browser cache for the frames just ahead of the playhead;
  // the blob endpoint sends a long private max-age, so by the time the <img> src
  // flips the bytes are already local.
  const prefetched = useRef<Set<number>>(new Set());
  useEffect(() => {
    prefetched.current = new Set();
  }, [fromMs, toMs, agentId, monitor]);
  useEffect(() => {
    if (frames.length === 0 || index < 0) return;
    // Look further ahead at higher rates, since each tick covers more history.
    const ahead = playing ? Math.max(6, Math.round(rate / 40)) : 3;
    for (let i = index + 1; i <= index + ahead && i < frames.length; i++) {
      const id = frames[i].id;
      if (prefetched.current.has(id)) continue;
      prefetched.current.add(id);
      // Fire-and-forget: the Image is only a cache warmer, never rendered.
      const img = new Image();
      img.decoding = "async";
      img.src = api.historyBlobUrl(agentId, id);
    }
    // Bound the memo set so a long scrub can't grow it without limit.
    if (prefetched.current.size > 2000) prefetched.current = new Set();
  }, [agentId, frames, index, playing, rate, monitor]);
}

function useFrameTextWords({
  agentId,
  current,
  loading,
  playing,
  showText,
}: Pick<PlayerStageProps, "agentId" | "current" | "loading" | "playing" | "showText">) {
  const [words, setWords] = useState<OcrWord[]>([]);
  // ── Selectable text overlay ─────────────────────────────────────────────────
  // Word boxes for the frame on screen. Fetched per frame rather than with the range
  // listing: 3000 frames' worth of word geometry would dwarf the metadata it rides
  // on. Skipped during playback — nobody selects text off a moving timelapse, and it
  // would fire a request per frame. The boxes clear with their fetch scope during
  // render; the effect below only fetches.
  const [prevWordsScope, setPrevWordsScope] = useState({
    agentId,
    current,
    loading,
    playing,
    showText,
  });
  if (
    prevWordsScope.agentId !== agentId ||
    prevWordsScope.current !== current ||
    prevWordsScope.loading !== loading ||
    prevWordsScope.playing !== playing ||
    prevWordsScope.showText !== showText
  ) {
    setPrevWordsScope({ agentId, current, loading, playing, showText });
    setWords([]);
  }
  useEffect(() => {
    if (!current || loading || playing || !current.has_ocr || !showText) return;
    let alive = true;
    api
      .historyFrameText(agentId, current.id)
      .then((res) => alive && setWords(res.words ?? []))
      .catch(() => alive && setWords([]));
    return () => {
      alive = false;
    };
  }, [agentId, current, loading, playing, showText]);

  return { words, setWords };
}

function selectedPlaybackIndex(
  frames: ScreenFrame[],
  selectedFrameId: number | null | undefined,
  playheadMs: number,
  indexAt: (ms: number) => number,
) {
  const selected =
    selectedFrameId == null
      ? -1
      : frames.findIndex(
          (frame) => frame.id === selectedFrameId && Date.parse(frame.captured_at) === playheadMs,
        );
  return selected >= 0 ? selected : indexAt(playheadMs);
}
