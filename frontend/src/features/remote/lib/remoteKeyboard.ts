// The viewer's keyboard → key presses on the device, by place on the keyboard
// (`KeyboardEvent.code`), with the character it printed here so that a device with another
// layout prints the same one.

export type KeyCommand =
  { type: "KeyDown"; code: string; char?: string; altgr?: true } | { type: "KeyUp"; code: string };

export type KeyEvent = Pick<
  KeyboardEvent,
  "code" | "key" | "repeat" | "ctrlKey" | "altKey" | "shiftKey" | "metaKey" | "getModifierState"
>;

/** The keys the device knows; the same as in `protocol/src/keys.rs`. */
export const REMOTE_KEY_CODES: ReadonlySet<string> = new Set([
  ...Array.from("ABCDEFGHIJKLMNOPQRSTUVWXYZ", (letter) => `Key${letter}`),
  ...Array.from("0123456789", (digit) => `Digit${digit}`),
  ...Array.from("0123456789", (digit) => `Numpad${digit}`),
  ...Array.from({ length: 24 }, (_, i) => `F${i + 1}`),
  ...["Escape", "Minus", "Equal", "Backspace", "Tab", "BracketLeft", "BracketRight", "Enter"],
  ...["Semicolon", "Quote", "Backquote", "Backslash", "Comma", "Period", "Slash", "Space"],
  ...["ControlLeft", "ControlRight", "ShiftLeft", "ShiftRight", "AltLeft", "AltRight"],
  ...["MetaLeft", "MetaRight", "ContextMenu", "CapsLock", "NumLock", "ScrollLock"],
  ...["NumpadMultiply", "NumpadSubtract", "NumpadAdd", "NumpadDecimal", "NumpadEqual"],
  ...["NumpadEnter", "NumpadDivide", "IntlBackslash", "IntlRo", "IntlYen", "KanaMode"],
  ...["Convert", "NonConvert", "MediaTrackPrevious", "MediaTrackNext", "MediaPlayPause"],
  ...["MediaStop", "AudioVolumeMute", "AudioVolumeDown", "AudioVolumeUp", "PrintScreen", "Pause"],
  ...["Home", "End", "PageUp", "PageDown", "Insert", "Delete"],
  ...["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"],
]);

const MODIFIERS = [
  { flag: "ctrlKey", codes: ["ControlLeft", "ControlRight"] },
  { flag: "altKey", codes: ["AltLeft", "AltRight"] },
  { flag: "shiftKey", codes: ["ShiftLeft", "ShiftRight"] },
  { flag: "metaKey", codes: ["MetaLeft", "MetaRight"] },
] as const;
const MODIFIER_CODES = new Set<string>(MODIFIERS.flatMap(({ codes }) => codes));

/** What the number pad does while Num Lock is off. */
const NUMPAD_NAVIGATION = new Set(
  "Home End PageUp PageDown Insert Delete ArrowUp ArrowDown ArrowLeft ArrowRight".split(" "),
);

const down = (code: string): KeyCommand => ({ type: "KeyDown", code });
const up = (code: string): KeyCommand => ({ type: "KeyUp", code });

export class RemoteKeyboard {
  private held = new Set<string>();
  /** A dead key (´, ^) waiting for the letter it goes on. */
  private dead: string | null = null;
  private pasteKey: "KeyV" | "Insert" = "KeyV";

  /** `mac`: Command acts as Ctrl, as the shortcuts of the device need it. */
  constructor(private readonly mac: boolean) {}

  /** Ctrl+V or Shift+Insert, which bring this computer's clipboard along. */
  isPaste(e: KeyEvent): boolean {
    if (e.altKey) return false;
    const command = this.mac ? e.metaKey : e.ctrlKey;
    // On a layout without Latin letters the key that has V elsewhere pastes.
    const v = e.key.toLowerCase() === "v" || (e.code === "KeyV" && e.key > "\x7f");
    this.pasteKey = e.shiftKey && e.key === "Insert" ? "Insert" : "KeyV";
    return this.pasteKey === "Insert" || (command && v);
  }

  /** The commands for a keydown, or null for a key only its text can stand for. */
  keyDown(e: KeyEvent): KeyCommand[] | null {
    const code = this.remoteCode(e);
    if (!code) return null;
    if (MODIFIER_CODES.has(code)) {
      if (this.held.has(code)) return [];
      this.held.add(code);
      return [down(code)];
    }
    // macOS reports Caps Lock as pressed while it is on.
    if (code === "CapsLock" && this.mac) return [down(code), up(code)];
    if (e.key === "Dead") {
      this.dead = code;
      return this.syncModifiers(e);
    }
    // Num Lock off, and nothing on this key.
    if (code === "Numpad5" && e.key === "Clear") return [];

    const commands = this.syncModifiers(e);
    const press = this.press(code, e);
    if (this.dead) {
      // Either the browser put the two together already, or the device does it.
      if (press.char && press.char.normalize("NFD").length === 1)
        commands.push(down(this.dead), up(this.dead));
      this.dead = null;
    }
    commands.push(press);
    // macOS never says that a key was let go while Command is down.
    if (this.mac && e.metaKey) commands.push(up(code));
    else this.held.add(code);
    return commands;
  }

  keyUp(e: KeyEvent): KeyCommand[] {
    const code = this.remoteCode(e);
    if (!code) return [];
    if (this.held.delete(code)) return [up(code)];
    // Windows tells a browser only that this one was let go.
    if (code === "PrintScreen" || (code === "CapsLock" && this.mac)) return [down(code), up(code)];
    return [];
  }

  /** The shortcut `isPaste` last recognized, for once the clipboard has arrived. */
  paste(): KeyCommand[] {
    if (this.pasteKey === "Insert") return [down("Insert"), up("Insert")];
    const press: KeyCommand[] = [{ type: "KeyDown", code: "KeyV", char: "v" }, up("KeyV")];
    const control = this.held.has("ControlLeft") || this.held.has("ControlRight");
    return control ? press : [down("ControlLeft"), ...press, up("ControlLeft")];
  }

  releaseAll(): KeyCommand[] {
    const commands = [...this.held].map(up);
    this.held.clear();
    this.dead = null;
    return commands;
  }

  private remoteCode(e: KeyEvent): string | null {
    let { code } = e;
    if (this.mac) code = code.replace("Meta", "Control");
    if (code.startsWith("Numpad") && NUMPAD_NAVIGATION.has(e.key)) code = e.key;
    return REMOTE_KEY_CODES.has(code) ? code : null;
  }

  private press(code: string, e: KeyEvent): KeyCommand & { type: "KeyDown" } {
    if (Array.from(e.key).length !== 1) return { type: "KeyDown", code };
    if (e.getModifierState("AltGraph")) return { type: "KeyDown", code, char: e.key, altgr: true };
    if (this.mac && e.altKey && !e.ctrlKey && !e.metaKey) {
      // Option writes @ and brackets on some layouts; elsewhere it stands for Alt.
      return /^[!-/:-@[-`{-~€]$/.test(e.key)
        ? { type: "KeyDown", code, char: e.key, altgr: true }
        : { type: "KeyDown", code };
    }
    return { type: "KeyDown", code, char: e.key };
  }

  /** Browsers miss modifiers pressed or let go while the page had no focus. */
  private syncModifiers(e: KeyEvent): KeyCommand[] {
    const commands: KeyCommand[] = [];
    const altgr = e.getModifierState("AltGraph");
    const wanted = {
      shiftKey: e.shiftKey,
      altKey: e.altKey,
      ctrlKey: e.ctrlKey || (this.mac && e.metaKey),
      metaKey: e.metaKey && !this.mac,
    };
    for (const { flag, codes } of MODIFIERS) {
      // AltGr is Ctrl and Alt together on Windows, but not reported as such.
      if (altgr && (flag === "ctrlKey" || flag === "altKey")) continue;
      const held = codes.filter((code) => this.held.has(code));
      if (wanted[flag] && held.length === 0) {
        this.held.add(codes[0]);
        commands.push(down(codes[0]));
      } else if (!wanted[flag]) {
        for (const code of held) {
          this.held.delete(code);
          commands.push(up(code));
        }
      }
    }
    return commands;
  }
}

/** Whether this browser runs on macOS or iOS, where Command does what Ctrl does elsewhere. */
export function isApplePlatform(): boolean {
  return /Mac|iPhone|iPad/.test(navigator.platform);
}
