import { useMediaQuery } from "@/hooks/useMediaQuery";

/**
 * How many of a log table's columns are showing. A full-width cell that spans a hidden column would
 * make the browser add an empty one, which leaves a gap at the end of every row.
 */
export function useVisibleColumns(columns: readonly { className: string }[]): number {
  const phone = useMediaQuery("(max-width: 639px)");
  const narrow = useMediaQuery("(max-width: 1023px)");
  return columns.filter(
    ({ className }) =>
      !(phone && className.includes("max-sm:hidden")) &&
      !(narrow && className.includes("max-lg:hidden")),
  ).length;
}
