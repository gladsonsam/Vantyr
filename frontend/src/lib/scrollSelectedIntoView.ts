/**
 * Centres the selected tab or link inside its own horizontal scroller (a phone's tab bar) without scrolling
 * the page. Returns nothing, so it can be an effect body.
 */
export function scrollSelectedIntoView(root: HTMLElement | null): void {
  const list = root?.querySelector<HTMLElement>('[role="tablist"]') ?? root;
  const tab = list?.querySelector<HTMLElement>('[aria-selected="true"], [aria-current="page"]');
  const scroller = [list, list?.parentElement].find(
    (el): el is HTMLElement => !!el && el.scrollWidth > el.clientWidth,
  );
  if (!scroller || !tab) return;
  const box = scroller.getBoundingClientRect();
  const tabBox = tab.getBoundingClientRect();
  scroller.scrollLeft += tabBox.left + tabBox.width / 2 - (box.left + box.width / 2);
}
