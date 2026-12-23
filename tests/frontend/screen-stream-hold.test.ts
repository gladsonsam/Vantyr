import { afterEach, beforeEach, expect, jest, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import type {
  FrameSource,
  FrameSourceOptions,
  ScreenStreamSource,
} from "../../frontend/src/features/remote/lib/screenStreamSource";

const { useScreenStream } =
  await import("../../frontend/src/features/remote/hooks/useScreenStream");
const { adaptiveScreenStreamSource } =
  await import("../../frontend/src/features/remote/hooks/videoStreamSource");
const { ScreenStreamSourceContext } =
  await import("../../frontend/src/features/remote/hooks/useScreenStreamSource");
const { RECONNECT_GRACE_MS, useSteadyOnline } =
  await import("../../frontend/src/features/remote/hooks/useAtMost");

let options: FrameSourceOptions;
const source: ScreenStreamSource = {
  audio: false,
  useFrames: (next) => {
    options = next;
    return {
      detectsStalls: false,
      failed: false,
      stop: () => {},
      render: () => null,
    } as unknown as FrameSource;
  },
};
let dom: JSDOM, root: Root;
let stream: ReturnType<typeof useScreenStream>;
let steady: boolean;
const onBeforeDisplay = () => {};
function Harness({
  online,
  streamEnabled = true,
  videoEnabled,
}: {
  online: boolean;
  streamEnabled?: boolean;
  videoEnabled?: boolean;
}) {
  steady = useSteadyOnline(online);
  stream = useScreenStream({
    agentId: "pc",
    videoEnabled,
    streamEnabled,
    online,
    blockedByRole: false,
    onBeforeDisplay,
  });
  const visible = stream.pictureVisible;
  return stream.frames.render({ streamEnabled, visible, transform: "" });
}
const render = (
  props: { online: boolean; streamEnabled?: boolean; videoEnabled?: boolean },
  from = source,
) =>
  act(async () =>
    root.render(
      createElement(
        ScreenStreamSourceContext.Provider,
        { value: from },
        createElement(Harness, props),
      ),
    ),
  );
const picture = () =>
  act(async () =>
    options.report({
      streaming: true,
      error: false,
      holds: true,
      size: { width: 1920, height: 1200 },
    }),
  );
const pass = (ms: number) => act(async () => void jest.advanceTimersByTime(ms));

beforeEach(() => {
  dom = new JSDOM('<!doctype html><div id="app"></div>', {
    url: "http://localhost",
    pretendToBeVisual: true,
  });
  jest.useFakeTimers();
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    localStorage: dom.window.localStorage,
    IS_REACT_ACT_ENVIRONMENT: true,
  });
  // The page's timers are the ones this test moves along.
  Object.assign(dom.window, { setTimeout, clearTimeout, setInterval, clearInterval });
  root = createRoot(document.getElementById("app")!);
});
afterEach(async () => {
  await act(async () => root.unmount());
  jest.useRealTimers();
  dom.window.close();
});

test("the last picture stays up while the device reconnects", async () => {
  await render({ online: true });
  expect(stream.holding).toBe(false);
  await picture();
  const before = stream.session;
  for (let round = 0; round < 2; round++) {
    await render({ online: false });
    expect([stream.holding, steady, stream.streaming]).toEqual([true, true, false]);
    expect(stream.aspectRatio).toBe("1920 / 1200");
    await pass(RECONNECT_GRACE_MS - 1000);
    await render({ online: true });
    expect(stream.holding).toBe(true);
    expect(stream.session).not.toBe(before);
    await picture();
    expect([stream.holding, stream.streaming]).toEqual([false, true]);
  }
});

test("a device that stays away is gone", async () => {
  await render({ online: true });
  await picture();
  await render({ online: false });
  await pass(RECONNECT_GRACE_MS);
  expect([stream.holding, steady]).toEqual([false, false]);
});

test("a picture that may no longer be seen, or of another screen, does not stay", async () => {
  await render({ online: true });
  await picture();
  await render({ online: true, streamEnabled: false });
  expect(stream.holding).toBe(false);
  await render({ online: true });
  await picture();
  await act(async () => stream.changeMonitor(1));
  expect(stream.holding).toBe(false);
});

test("a device that was off to begin with is not waited for", async () => {
  await render({ online: false });
  expect([stream.holding, steady]).toEqual([false, false]);
});

/** A keyframe as the server sends it; the decoder below does not look at the picture. */
function videoPacket(): Uint8Array {
  const text = JSON.stringify({
    type: "capture_geometry",
    schema_version: 1,
    geometry: {
      capture_id: "0190a0e4-0000-7000-8000-000000000001",
      geometry_revision: 1,
      monitor_index: 0,
      desktop: { x: 0, y: 0, physical_width: 1920, physical_height: 1080 },
      frame_width: 1920,
      frame_height: 1080,
    },
    keyframe: true,
    sequence: 1,
    timestamp_us: 1000,
  });
  const picture = [0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x28, 0, 0, 1, 0x68, 1, 0, 0, 1, 0x65, 9, 9];
  const packet = Buffer.alloc(12 + text.length + picture.length);
  packet.writeUInt32LE(packet.length - 4, 0);
  packet.write(`H264`, 4);
  packet.writeUInt32LE(text.length, 8);
  packet.write(text, 12);
  packet.set(picture, 12 + text.length);
  return new Uint8Array(packet);
}

test("the pixels stay on the canvas until then, but nothing can be clicked on them", async () => {
  let connected: ReadableStreamDefaultController<Uint8Array>[] = [];
  const real = globalThis.fetch;
  class Decoder extends EventTarget {
    state = "unconfigured";
    decodeQueueSize = 0;
    constructor(private readonly to: { output: (frame: unknown) => void }) {
      super();
    }
    configure() {
      this.state = "configured";
    }
    decode({ timestamp }: { timestamp: number }) {
      this.to.output({ timestamp, displayWidth: 1920, displayHeight: 1080, close: () => {} });
    }
    close() {
      this.state = "closed";
    }
  }
  Object.assign(globalThis, {
    VideoDecoder: Decoder,
    EncodedVideoChunk: class {
      timestamp: number;
      constructor(init: { timestamp: number }) {
        this.timestamp = init.timestamp;
      }
    },
    fetch: async (url: string) =>
      new Response(
        String(url).includes("/video?")
          ? new ReadableStream({ start: (stream) => void connected.push(stream) })
          : "{}",
      ),
  });
  dom.window.HTMLCanvasElement.prototype.getContext = (() => ({
    drawImage: () => {},
  })) as never;
  const show = (online: boolean) =>
    render({ online, videoEnabled: true }, adaptiveScreenStreamSource);
  const arrive = () =>
    act(async () => {
      connected.at(-1)!.enqueue(videoPacket());
      for (let turn = 0; turn < 20; turn++) await Promise.resolve();
    });
  try {
    await show(true);
    const canvas = document.querySelector("canvas")!;
    const state = () => [canvas.width, canvas.style.display, stream.frames.inputStamp().ok];
    expect(state()).toEqual([1, "none", false]);
    await arrive();
    expect(state()).toEqual([1920, "block", true]);
    await show(false);
    expect(state()).toEqual([1920, "block", false]);
    await show(true);
    expect(connected).toHaveLength(2);
    expect(state()).toEqual([1920, "block", false]);
    await arrive();
    expect(state()).toEqual([1920, "block", true]);
    await show(false);
    await pass(RECONNECT_GRACE_MS);
    expect(state()).toEqual([1, "none", false]);
    expect(document.querySelector("canvas")).toBe(canvas);
  } finally {
    connected = [];
    globalThis.fetch = real;
    Reflect.deleteProperty(globalThis, "VideoDecoder");
    Reflect.deleteProperty(globalThis, "EncodedVideoChunk");
  }
});
