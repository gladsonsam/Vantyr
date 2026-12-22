import { lazy, useState, type ComponentType } from "react";

const RELOADED_KEY = "vantyr-reloaded-at";
const RELOAD_AGAIN_AFTER_MS = 60_000;

/**
 * After an update of the server, a tab that was left open asks for page files that no longer
 * exist. Loading the site again gets the new ones; if that just happened, it is a real failure.
 */
function reloadForNewVersion(error: unknown): Promise<never> {
  const last = Number(sessionStorage.getItem(RELOADED_KEY));
  if (Date.now() - last < RELOAD_AGAIN_AFTER_MS) throw error;
  sessionStorage.setItem(RELOADED_KEY, String(Date.now()));
  window.location.reload();
  return new Promise(() => undefined);
}

/** Every lazily loaded page, in the order it is declared. */
const pages: (() => Promise<unknown>)[] = [];

/**
 * A page in its own bundle. Once `preloadPages` has fetched it, it renders straight away; before
 * that it suspends like any lazy component.
 */
export function lazyPage<Props extends object>(
  load: () => Promise<ComponentType<Props>>,
): ComponentType<Props> {
  let loaded: ComponentType<Props> | null = null;
  const fetchPage = async () => {
    loaded = await load();
    return { default: loaded };
  };
  const Lazy = lazy(() =>
    fetchPage().catch(reloadForNewVersion),
  ) as unknown as ComponentType<Props>;
  pages.push(fetchPage);

  return function LazyPage(props: Props) {
    // Decided once per visit: swapping it later would remount the page.
    const [Page] = useState(() => loaded ?? Lazy);
    return <Page {...props} />;
  };
}

let started = false;

/** Fetches the pages nobody has opened yet, one at a time, while the browser has nothing else to do. */
export function preloadPages() {
  if (started) return;
  started = true;
  let position = 0;
  const next = () => {
    // The live list: a page can bring lazy parts of its own (the terminal does).
    const fetchPage = pages[position++];
    // A page that fails here is fetched again when it is opened.
    if (fetchPage)
      void fetchPage()
        .catch(() => undefined)
        .then(whenIdle);
  };
  const whenIdle = () => {
    if ("requestIdleCallback" in window) window.requestIdleCallback(next, { timeout: 2_000 });
    else setTimeout(next, 50);
  };
  whenIdle();
}
