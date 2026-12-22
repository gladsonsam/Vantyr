/** Why the list is empty, in the words of whatever narrowed it. */
export function emptyMessage(input: {
  query: string;
  status: string;
  hiddenViews: number;
}): string {
  const q = input.query.trim();
  if (q) return `Nothing matches “${q}”`;
  if (input.status !== "all") return "Nothing with that outcome";
  return input.hiddenViews > 0 ? "Only page views recorded" : "Nothing recorded yet";
}
