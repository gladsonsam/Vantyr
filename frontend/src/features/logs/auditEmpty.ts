/** Why the list is empty, in the words of whatever narrowed it. */
export function emptyMessage(input: {
  query: string;
  status: string;
  hiddenSystem: number;
}): string {
  const q = input.query.trim();
  if (q) return `Nothing matches “${q}”`;
  if (input.status !== "all") return "Nothing with that outcome";
  return input.hiddenSystem > 0 ? "Only system activity recorded" : "Nothing recorded yet";
}
