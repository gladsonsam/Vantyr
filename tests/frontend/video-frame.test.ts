import { describe, expect, test } from "bun:test";
import {
  VideoPacketParser,
  type VideoPacket,
} from "../../frontend/src/features/remote/lib/videoFrame";

const KEYFRAME = [0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x28, 0, 0, 1, 0x68, 1, 0, 0, 1, 0x65, 9, 9];
const DEPENDENT = [0, 0, 0, 1, 0x41, 9, 9];

function framed(keyframe: boolean, payload: number[], sequence = 1): Uint8Array {
  const metadata = new TextEncoder().encode(
    JSON.stringify({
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
      keyframe,
      sequence,
      timestamp_us: sequence * 1000,
    }),
  );
  const packet = new Uint8Array(12 + metadata.length + payload.length);
  const view = new DataView(packet.buffer);
  view.setUint32(0, packet.length - 4, true);
  packet.set(new TextEncoder().encode("H264"), 4);
  view.setUint32(8, metadata.length, true);
  packet.set(metadata, 12);
  packet.set(payload, 12 + metadata.length);
  return packet;
}

function parse(bytes: Uint8Array, chunk = bytes.length): VideoPacket[] {
  const packets: VideoPacket[] = [];
  const parser = new VideoPacketParser();
  for (let at = 0; at < bytes.length; at += chunk)
    parser.push(bytes.subarray(at, at + chunk), (packet) => packets.push(packet));
  parser.finish();
  return packets;
}

describe("video frames", () => {
  test("a keyframe names its codec and later frames only carry changes", () => {
    const stream = new Uint8Array([...framed(true, KEYFRAME, 1), ...framed(false, DEPENDENT, 2)]);
    for (const chunk of [stream.length, 7, 1]) {
      const packets = parse(stream, chunk);
      expect(packets.map((p) => [p.keyframe, p.codec, p.timestamp])).toEqual([
        [true, "avc1.42c028", 1000],
        [false, "", 2000],
      ]);
      expect([...packets[1].data]).toEqual(DEPENDENT);
    }
  });

  test("a frame that is not what it says it is stops the stream", () => {
    expect(() => parse(framed(true, DEPENDENT))).toThrow();
    expect(() => parse(framed(false, KEYFRAME))).toThrow();
    expect(() => parse(framed(true, [0, 0, 1, 0x65, 9]))).toThrow();
    expect(() => parse(framed(false, [1, 2, 3, 4, 5]))).toThrow();
  });
});
