import type { MouseEvent } from "react";
import { prefersReducedMotion } from "@/lib/motion";

/**
 * Page changes where something on the old page becomes something on the new one: a device card's
 * picture grows into that device's screen. The browser pairs up the elements marked
 * `data-shared="screen|icon|name"` inside a `data-shared-scope` (the names are in ui.css). A device
 * page is always a scope; in the list, only the card being opened or returned to is one.
 */
const SCOPE = "data-shared-scope";
/** How long the old page may stay on screen for the new one to be ready. */
const PAGE_WAIT_MS = 150;
const PICTURE_WAIT_MS = 50;

let onCommit: (() => void) | null = null;
let current: ViewTransition | null = null;
let marked: Element | null = null;

/** The layout calls this after every page change it has put on screen. */
export function pageCommitted() {
  const callback = onCommit;
  onCommit = null;
  callback?.();
}

const wait = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

function mark(element: Element | null) {
  marked?.removeAttribute(SCOPE);
  element?.setAttribute(SCOPE, "");
  marked = element;
}

async function pictureReady() {
  const picture = document.querySelector<HTMLImageElement>(
    `[${SCOPE}] [data-shared="screen"] img[data-picture-at]`,
  );
  if (picture) await Promise.race([picture.decode().catch(() => undefined), wait(PICTURE_WAIT_MS)]);
}

/**
 * Runs `go` (a navigation to another page) as a shared page change. `from` is the list card being
 * opened; `arrive` runs once the new page is up and returns the list card being returned to.
 */
export function navigateShared(
  go: () => void,
  { from = null, arrive }: { from?: Element | null; arrive?: () => Element | null } = {},
) {
  if (!("startViewTransition" in document) || prefersReducedMotion()) {
    onCommit = () => void arrive?.();
    go();
    return;
  }
  const root = document.documentElement;
  root.dataset.nav = "";
  mark(from);
  const transition = document.startViewTransition(async () => {
    const committed = new Promise<void>((resolve) => {
      onCommit = resolve;
    });
    go();
    await Promise.race([committed, wait(PAGE_WAIT_MS)]);
    mark(arrive?.() ?? null);
    await pictureReady();
  });
  current = transition;
  const done = () => {
    // A newer page change that cut this one short still needs its marks.
    if (current !== transition) return;
    current = null;
    delete root.dataset.nav;
    mark(null);
  };
  // The browser skips the animation when it can't run it; the page has changed either way.
  transition.ready.catch(() => undefined);
  transition.finished.then(done, done);
}

/** Lets a link run its own page change on a plain click; new-tab clicks stay the browser's. */
export function onPlainClick(run: () => void) {
  return (event: MouseEvent) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
      return;
    event.preventDefault();
    run();
  };
}

/** The scrolling area of the page. */
export function pageScroller(): HTMLElement | null {
  return document.querySelector<HTMLElement>("[data-page-scroll]");
}
