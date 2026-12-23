import { useCallback, useEffect, useRef, useState } from "react";
import { useWsEvent } from "@/app/providers/useWsEvent";
import {
  DESKTOP_PATH,
  sendFileChunks,
  uploadChunkCount,
  uploadTimeoutMs,
} from "@/features/files/fileTransfer";

/** How long the outcome stays on the screen. */
const NOTE_MS = 4000;

/** Files dropped or pasted on the screen go to the device's desktop. */
export function useDesktopUpload(
  agentId: string,
  sendWsMessage: (message: unknown) => void,
  /** The device can take them and allows it; `upload` is null otherwise. */
  allowed: boolean,
) {
  const [note, setNote] = useState("");
  const waiting = useRef<{ path: string; done: (error: string) => void } | null>(null);
  const queue = useRef<File[]>([]);
  const busy = useRef(false);

  useWsEvent(["file_upload_result", "command_rejected"], (message) => {
    const current = waiting.current;
    if (!current || message.agent_id !== agentId) return;
    if (message.event === "command_rejected") {
      if (message.module === "files")
        current.done(message.error || "Files are off on this device.");
    } else if (message.data?.path === current.path)
      current.done(message.data.ok ? "" : message.data.error || "The device refused the file.");
  });

  useEffect(() => {
    if (!note || busy.current) return;
    const timer = window.setTimeout(() => setNote(""), NOTE_MS);
    return () => window.clearTimeout(timer);
  }, [note]);

  const upload = useCallback(
    async (files: File[]) => {
      queue.current.push(...files);
      if (busy.current) return;
      busy.current = true;
      let sent = 0;
      let outcome = "";
      for (let file = queue.current.shift(); file; file = queue.current.shift()) {
        // One at a time, so that a large file does not hold up the others' answers.
        // react-doctor-disable-next-line react-doctor/async-await-in-loop
        const error = await uploadOne(file, waiting, setNote, (cmd) =>
          sendWsMessage({ type: "control", agent_id: agentId, cmd }),
        );
        if (error) outcome = `Couldn’t copy ${file.name}: ${error}`;
        else sent += 1;
      }
      busy.current = false;
      setNote(outcome || (sent === 1 ? "Copied to the desktop" : `${sent} files on the desktop`));
    },
    [agentId, sendWsMessage],
  );

  return { note, upload: allowed ? upload : null };
}

/** Resolves with what went wrong, or "". */
async function uploadOne(
  file: File,
  waiting: React.RefObject<{ path: string; done: (error: string) => void } | null>,
  setNote: (note: string) => void,
  send: (cmd: Record<string, unknown>) => void,
): Promise<string> {
  const path = DESKTOP_PATH + file.name;
  let timer: number | undefined;
  const answer = new Promise<string>((resolve) => {
    waiting.current = { path, done: resolve };
    timer = window.setTimeout(
      () => resolve("the device did not answer."),
      uploadTimeoutMs(uploadChunkCount(file.size)),
    );
  });
  try {
    await sendFileChunks(file, path, send, (percent) =>
      setNote(`Copying ${file.name} to the desktop, ${percent}%`),
    );
    return await answer;
  } catch {
    // A folder looks like a file until it is read.
    return "it can’t be read.";
  } finally {
    window.clearTimeout(timer);
    waiting.current = null;
  }
}
