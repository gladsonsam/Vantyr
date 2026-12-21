export const OPEN_COMMAND_MENU_EVENT = "vantyr:open-command-menu";

/** Opens the ⌘K palette from anywhere (the device header's search button, a menu item). */
export function openCommandMenu(): void {
  window.dispatchEvent(new Event(OPEN_COMMAND_MENU_EVENT));
}
