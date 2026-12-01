import { expect, test } from "bun:test";
import { forEachConcurrent } from "../../frontend/src/lib/forEachConcurrent";

test("finishes independent requests after a failure without exceeding the I/O budget", async () => {
  const visited: number[] = [];
  let active = 0;
  let peak = 0;
  const failure = new Error("one router unavailable");
  const result = forEachConcurrent([0, 1, 2, 3, 4], async (item) => {
    active += 1;
    peak = Math.max(peak, active);
    await Promise.resolve();
    visited.push(item);
    active -= 1;
    if (item === 1) throw failure;
  });
  await expect(result).rejects.toBe(failure);
  expect(visited.sort()).toEqual([0, 1, 2, 3, 4]);
  expect(peak).toBe(2);
  expect(active).toBe(0);
});
