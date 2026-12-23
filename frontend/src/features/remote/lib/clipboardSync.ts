import { isApiError } from "@/api";
import type { ClipboardReply } from "@/api/endpoints/remote";
import { base64ToBytes } from "@/features/files/fileTransfer";

export type ClipboardContent = { text: string } | { png: Blob };

/** One request to the device's clipboard, the control token left to the caller. */
type Exchange = (
  request:
    | { action: "watch"; after?: number }
    | { action: "write"; text: string }
    | { action: "write"; png: string },
  signal: AbortSignal,
) => Promise<ClipboardReply>;

export interface ClipboardDeps {
  exchange: Exchange;
  /** Put something on this computer's clipboard; rejects when the browser does not allow it now. */
  writeLocal: (content: ClipboardContent) => Promise<void>;
  wait?: (ms: number) => Promise<void>;
}

const WRITE_TIMEOUT_MS = 20_000;
/** The device's own copy of a picture just sent there looks like a new one. */
const PICTURE_ECHO_MS = 2000;

/**
 * Keeps the two clipboards the same while the device is controlled: what is copied there comes here
 * at once; what is copied here goes there when it is pasted.
 */
export class ClipboardSync {
  /** The device's clipboard already holds what this computer's does. */
  private same = false;
  /** This computer's side of `same`, see `gist`; `null` when it holds something older. */
  private here: string | null = null;
  /** The text on the device's clipboard, as far as we know. */
  private lastText: string | null = null;
  private pictureSentAt = -Infinity;
  private ownRevision: number | undefined;
  private writing: Promise<unknown> = Promise.resolve();
  /** What the browser has not let us put on this computer's clipboard yet. */
  private refused: ClipboardContent | null = null;
  private readonly wait: (ms: number) => Promise<void>;

  constructor(private readonly deps: ClipboardDeps) {
    this.wait = deps.wait ?? ((ms) => new Promise((resolve) => setTimeout(resolve, ms)));
  }

  /** Something may have been copied on this computer. */
  localChanged() {
    this.same = false;
    this.refused = null;
  }

  /** Browsers allow writing only with the page in front, some only right after a click or key. */
  async retry() {
    const content = this.refused;
    if (!content) return;
    this.refused = null;
    await this.deliver(content);
  }

  /** Make the device's clipboard hold what is pasted here. Rejects when it could not. */
  async send(content: ClipboardContent | null) {
    if (!content || ("text" in content && gist(content) === this.lastText)) return;
    // Buttons on this page can copy without `localChanged` hearing of it.
    if (this.same && (this.here === null || this.here === gist(content))) return;
    const request =
      "text" in content
        ? { action: "write" as const, text: content.text }
        : { action: "write" as const, png: await toBase64(content.png) };
    this.lastText = "text" in content ? gist(content) : null;
    if ("png" in content) this.pictureSentAt = performance.now();
    const written = this.deps.exchange(request, AbortSignal.timeout(WRITE_TIMEOUT_MS));
    this.writing = written.catch(() => {});
    try {
      this.ownRevision = (await written).revision;
      this.same = true;
      this.here = gist(content);
      if ("png" in content) this.pictureSentAt = performance.now();
    } catch (error) {
      this.lastText = null;
      throw error;
    }
  }

  /** Follow the device's clipboard until `signal` aborts or the device refuses. */
  async follow(signal: AbortSignal) {
    let after: number | undefined;
    let failures = 0;
    while (!signal.aborted) {
      try {
        // One request waits for the next change.
        // react-doctor-disable-next-line react-doctor/async-await-in-loop
        const reply = await this.deps.exchange({ action: "watch", after }, signal);
        failures = 0;
        if (reply.revision === undefined) return;
        const changed = after !== undefined && after !== reply.revision;
        after = reply.revision;
        if (changed) await this.received(reply);
      } catch (error) {
        if (signal.aborted) return;
        const status = isApiError(error) ? error.status : 0;
        // Not allowed (any more), or a device that knows no such request.
        if (status === 400 || status === 403 || status === 409) return;
        failures += 1;
        await this.wait(status === 429 ? 1000 : Math.min(30_000, 1000 * 2 ** failures));
      }
    }
  }

  private async received({ text, png, revision }: ClipboardReply) {
    await this.writing;
    if (revision === this.ownRevision) return;
    if (text !== undefined) {
      const known = this.lastText;
      this.lastText = gist({ text });
      if (this.same && this.lastText === known) return;
      await this.deliver({ text });
    } else if (png === undefined) {
      // Something that stays there, such as a password; pasting still means that.
      this.lastText = null;
      this.same = true;
      this.here = null;
    } else if (performance.now() - this.pictureSentAt > PICTURE_ECHO_MS) {
      this.lastText = null;
      await this.deliver({
        png: new Blob([base64ToBytes(png) as BlobPart], { type: "image/png" }),
      });
    }
  }

  private async deliver(content: ClipboardContent) {
    // Even when the browser refuses, pasting should now mean the newer copy.
    this.same = true;
    this.here = null;
    try {
      await this.deps.writeLocal(content);
      this.here = gist(content);
    } catch {
      this.refused = content;
    }
  }
}

/** Enough to tell copies apart: the text (Windows changes its line ends), nothing for a picture. */
function gist(content: ClipboardContent): string {
  return "text" in content ? content.text.replace(/\r\n/g, "\n") : "";
}

async function toBase64(blob: Blob): Promise<string> {
  const url = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = () => reject(reader.error ?? new Error("Couldn't read the picture."));
    reader.readAsDataURL(blob);
  });
  return url.slice(url.indexOf(",") + 1);
}

export async function writeBrowserClipboard(content: ClipboardContent) {
  if ("text" in content) await navigator.clipboard.writeText(content.text);
  else await navigator.clipboard.write([new ClipboardItem({ "image/png": content.png })]);
}

export type Pasted =
  | { kind: "content"; content: ClipboardContent | null }
  /** Files copied in a file manager. */
  | { kind: "files"; files: File[] };

/** What a paste or drop carries. Text wins: spreadsheets add a picture of the cells. */
export function pastedContent(data: Pick<DataTransfer, "files" | "getData">): Pasted {
  const text = data.getData("text/plain");
  const files = [...data.files];
  if (text && !files.some((file) => file.type !== "image/png"))
    return { kind: "content", content: { text } };
  if (files.length === 0) return { kind: "content", content: null };
  // Browsers give a copied picture this name; anything else is a file.
  const [file] = files;
  if (files.length === 1 && file.type === "image/png" && file.name === "image.png")
    return { kind: "content", content: { png: file } };
  return { kind: "files", files };
}
