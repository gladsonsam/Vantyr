/** Finish independent requests with bounded I/O, then report any failure. */
export async function forEachConcurrent<T>(
  items: readonly T[],
  visit: (item: T) => Promise<unknown>,
  concurrency = 2,
): Promise<void> {
  let next = 0;
  const errors: unknown[] = [];
  async function work(): Promise<void> {
    const index = next++;
    if (index >= items.length) return;
    try {
      await visit(items[index]);
    } catch (error) {
      errors.push(error);
    }
    return work();
  }
  await Promise.all(
    Array.from({ length: Math.min(items.length, Math.max(1, Math.floor(concurrency))) }, work),
  );
  if (errors.length) throw errors[0];
}
