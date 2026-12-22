import { useEffect, useLayoutEffect, useRef, type RefObject } from "react";

/** Quick to leave, gentle to settle. The same curve is `--ease-settle` in ui.css. */
const EASE_SETTLE = "cubic-bezier(0.22, 1, 0.36, 1)";

export function prefersReducedMotion(): boolean {
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/** A shared-element page change is running; it already animates the whole page. */
export function pageIsTransitioning(): boolean {
  return document.documentElement.dataset.nav !== undefined;
}

/**
 * Lifts an element into place. It starts readable and is done before a hand reaches the mouse:
 * nothing here may ever be something to wait for.
 */
function riseIn(element: Element, { delay = 0, distance = 6, duration = 160 } = {}) {
  element.animate(
    [
      { opacity: 0.3, transform: `translateY(${distance}px)` },
      { opacity: 1, transform: "none" },
    ],
    { duration, delay, easing: EASE_SETTLE, fill: "backwards" },
  );
}

/** Replays a short entrance on `ref` each time `key` changes, without remounting what is inside. */
export function useEnterOn(ref: RefObject<HTMLElement | null>, key: string) {
  useLayoutEffect(() => {
    if (!ref.current || prefersReducedMotion() || pageIsTransitioning()) return;
    riseIn(ref.current, { duration: 120, distance: 4 });
  }, [ref, key]);
}

/** Brings the direct children of `ref` in one after another, once, when it first appears. */
export function useStaggerIn(ref: RefObject<HTMLElement | null>, { withPage = false } = {}) {
  useLayoutEffect(() => {
    if (!ref.current || prefersReducedMotion()) return;
    // During a page change the picture in flight needs its card in place already.
    if (!withPage && pageIsTransitioning()) return;
    let index = 0;
    for (const child of ref.current.children) {
      if (child.hasAttribute("data-still")) continue;
      riseIn(child, { delay: Math.min(index, 4) * 15 });
      index += 1;
    }
  }, [ref, withPage]);
}

/**
 * When the active entry of a menu changes, its highlight glides over from the previous one instead
 * of jumping. `key` changes whenever the open page might have.
 */
export function useGlidingHighlight(ref: RefObject<HTMLElement | null>, key: string) {
  const previous = useRef<Element | null>(null);
  useEffect(() => {
    const menu = ref.current;
    const next = menu?.querySelector("[data-active]") ?? null;
    const from = previous.current;
    previous.current = next;
    if (!menu || !next || !from || from === next || !from.isConnected) return;
    if (prefersReducedMotion() || pageIsTransitioning()) return;

    const origin = menu.getBoundingClientRect();
    const place = (element: Element) => {
      const box = element.getBoundingClientRect();
      return {
        top: `${box.top - origin.top + menu.scrollTop}px`,
        left: `${box.left - origin.left}px`,
        width: `${box.width}px`,
        height: `${box.height}px`,
      };
    };
    const highlight = document.createElement("span");
    highlight.ariaHidden = "true";
    highlight.className = "pointer-events-none absolute rounded-lg bg-primary/10";
    menu.append(highlight);
    const timing = { duration: 140, easing: EASE_SETTLE };
    const glide = highlight.animate([place(from), place(next)], timing);
    next.animate({ backgroundColor: ["transparent", "transparent"] }, timing);
    const remove = () => highlight.remove();
    glide.onfinish = remove;
    return () => {
      glide.cancel();
      remove();
    };
  }, [ref, key]);
}
