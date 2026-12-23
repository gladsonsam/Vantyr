import { afterEach, beforeEach, expect, jest, test } from "bun:test";
import { startFleetFeed, type FleetFeedState } from "../../frontend/src/app/providers/fleetFeed";

let state: FleetFeedState;
let loads: number;
let answer: () => Promise<void>;
const feed = () =>
  startFleetFeed(
    () => {
      loads += 1;
      return answer();
    },
    (next) => (state = next),
  );
const pass = async (ms: number) => {
  jest.advanceTimersByTime(ms);
  for (let i = 0; i < 5; i++) await Promise.resolve();
};
beforeEach(() => {
  jest.useFakeTimers();
  loads = 0;
  answer = async () => {};
});
afterEach(() => jest.useRealTimers());

test("the socket's list is enough on its own", async () => {
  const running = feed();
  running.onStatus("connected");
  running.onSnapshot();
  await pass(10_000);
  expect(state).toEqual({ ready: true, liveOff: false, failed: false });
  expect(loads).toBe(0);
  running.stop();
});

test("without a socket the list is asked for after two seconds, then every 30", async () => {
  const running = feed();
  running.onStatus("disconnected");
  await pass(1_900);
  expect(loads).toBe(0);
  await pass(200);
  expect(state).toEqual({ ready: true, liveOff: false, failed: false });
  await pass(3_000);
  expect(state.liveOff).toBe(true);
  await pass(25_000);
  expect(loads).toBe(2);
  running.stop();
});

test("when both fail it says so, and trying again recovers", async () => {
  answer = async () => {
    throw new Error("offline");
  };
  const running = feed();
  await pass(2_000);
  expect(state).toEqual({ ready: false, liveOff: false, failed: true });
  answer = async () => {};
  await running.retry();
  expect(state).toMatchObject({ ready: true, failed: false });
  running.stop();
});

test("a drop is mentioned only when it lasts, and reconnect attempts don't put it off", async () => {
  const running = feed();
  running.onSnapshot();
  running.onStatus("disconnected");
  await pass(3_000);
  running.onStatus("connecting");
  expect(state.liveOff).toBe(false);
  await pass(2_100);
  expect(state.liveOff).toBe(true);
  running.onSnapshot();
  expect(state.liveOff).toBe(false);
  running.onStatus("disconnected");
  running.onSnapshot();
  await pass(6_000);
  expect(state.liveOff).toBe(false);
  running.stop();
});

test("a failed poll means nothing while the socket works", async () => {
  answer = async () => {
    throw new Error("offline");
  };
  const running = feed();
  running.onSnapshot();
  await pass(31_000);
  expect(state).toEqual({ ready: true, liveOff: false, failed: false });
  running.stop();
});
