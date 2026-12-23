import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import {
  REMOTE_KEY_CODES,
  RemoteKeyboard,
  type KeyEvent,
} from "../../frontend/src/features/remote/lib/remoteKeyboard";

const press = (
  code: string,
  key: string,
  held: Partial<Record<"ctrl" | "alt" | "shift" | "meta" | "altgr", boolean>> = {},
): KeyEvent => ({
  code,
  key,
  repeat: false,
  ctrlKey: held.ctrl ?? false,
  altKey: held.alt ?? false,
  shiftKey: held.shift ?? false,
  metaKey: held.meta ?? false,
  getModifierState: (name: string) => name === "AltGraph" && (held.altgr ?? false),
});
const brief = (commands: { type: string; code: string }[] | null) =>
  commands?.map(({ type, code }) => `${type === "KeyDown" ? "+" : "-"}${code}`).join(" ");

test("the dashboard and the device agree on the names of the keys", () => {
  const source = readFileSync(new URL("../../protocol/src/keys.rs", import.meta.url), "utf8");
  const known = [...source.matchAll(/^ {4}key\("(\w+)"/gm)].map(([, code]) => code);
  expect([...REMOTE_KEY_CODES].sort()).toEqual(known.sort());
});

test("keys go down and up by place, with the character they print here", () => {
  const keyboard = new RemoteKeyboard(false);
  expect(keyboard.keyDown(press("KeyQ", "a"))).toEqual([
    { type: "KeyDown", code: "KeyQ", char: "a" },
  ]);
  expect(brief(keyboard.keyUp(press("KeyQ", "a")))).toBe("-KeyQ");
  // The Enter that pressed "Take control" is let go over the screen.
  expect(keyboard.keyUp(press("Enter", "Enter"))).toEqual([]);
  expect(keyboard.keyDown(press("", "a"))).toBeNull();
});

test("modifiers missed while the page had no focus are made up for", () => {
  const keyboard = new RemoteKeyboard(false);
  expect(brief(keyboard.keyDown(press("KeyC", "c", { ctrl: true })))).toBe("+ControlLeft +KeyC");
  expect(brief(keyboard.keyDown(press("KeyA", "a")))).toBe("-ControlLeft +KeyA");
  expect(brief(keyboard.releaseAll())).toBe("-KeyC -KeyA");
  expect(keyboard.releaseAll()).toEqual([]);
});

test("AltGr keeps the Ctrl and Alt that Windows holds for it", () => {
  const keyboard = new RemoteKeyboard(false);
  keyboard.keyDown(press("ControlLeft", "Control", { ctrl: true }));
  keyboard.keyDown(press("AltRight", "AltGraph", { altgr: true }));
  expect(keyboard.keyDown(press("KeyQ", "@", { altgr: true }))).toEqual([
    { type: "KeyDown", code: "KeyQ", char: "@", altgr: true },
  ]);
});

test("the number pad follows this computer's Num Lock", () => {
  const keyboard = new RemoteKeyboard(false);
  expect(brief(keyboard.keyDown(press("Numpad7", "Home")))).toBe("+Home");
  expect(brief(keyboard.keyDown(press("Numpad7", "7")))).toBe("+Numpad7");
  expect(keyboard.keyDown(press("Numpad5", "Clear"))).toEqual([]);
});

test("a dead key waits for its letter", () => {
  const keyboard = new RemoteKeyboard(false);
  expect(keyboard.keyDown(press("Equal", "Dead"))).toEqual([]);
  expect(brief(keyboard.keyDown(press("KeyE", "é")))).toBe("+KeyE");
  keyboard.releaseAll();
  keyboard.keyDown(press("Equal", "Dead"));
  expect(brief(keyboard.keyDown(press("KeyE", "e")))).toBe("+Equal -Equal +KeyE");
});

test("on a Mac Command is Ctrl, and keys do not stick under it", () => {
  const keyboard = new RemoteKeyboard(true);
  expect(brief(keyboard.keyDown(press("MetaLeft", "Meta", { meta: true })))).toBe("+ControlLeft");
  expect(brief(keyboard.keyDown(press("KeyC", "c", { meta: true })))).toBe("+KeyC -KeyC");
  expect(brief(keyboard.keyUp(press("MetaLeft", "Meta")))).toBe("-ControlLeft");
  expect(brief(keyboard.keyUp(press("CapsLock", "CapsLock")))).toBe("+CapsLock -CapsLock");
  expect(keyboard.keyDown(press("KeyL", "@", { alt: true }))).toContainEqual({
    type: "KeyDown",
    code: "KeyL",
    char: "@",
    altgr: true,
  });
});

test("Print Screen, of which only the release is reported, is pressed", () => {
  const keyboard = new RemoteKeyboard(false);
  expect(brief(keyboard.keyUp(press("PrintScreen", "PrintScreen")))).toBe(
    "+PrintScreen -PrintScreen",
  );
});

test("pasting uses the shortcut that was pressed", () => {
  const keyboard = new RemoteKeyboard(false);
  expect(keyboard.isPaste(press("KeyV", "v"))).toBe(false);
  expect(keyboard.isPaste(press("Insert", "Insert", { shift: true }))).toBe(true);
  expect(brief(keyboard.paste())).toBe("+Insert -Insert");
  expect(keyboard.isPaste(press("KeyV", "v", { ctrl: true }))).toBe(true);
  expect(brief(keyboard.paste())).toBe("+ControlLeft +KeyV -KeyV -ControlLeft");
  keyboard.keyDown(press("ControlLeft", "Control", { ctrl: true }));
  expect(brief(keyboard.paste())).toBe("+KeyV -KeyV");
});
