import type { ReactNode } from "react";

/** What an opened row shows: every recorded fact, named, across the width of the table. */
export function FactsRow({
  id,
  span,
  facts,
  children,
}: {
  id: string;
  span: number;
  facts: [label: string, value: string][];
  /** Shown under the facts. */
  children?: ReactNode;
}) {
  return (
    <tr id={id} className="bg-muted/20">
      <td colSpan={span} className="px-5 py-4 max-sm:px-4">
        <dl className="grid grid-cols-2 gap-x-8 gap-y-3 xl:grid-cols-4">
          {facts.map(([label, value]) => (
            <div key={label} className="min-w-0">
              <dt className="text-xs text-muted-foreground">{label}</dt>
              <dd className="break-words">{value}</dd>
            </div>
          ))}
        </dl>
        {children}
      </td>
    </tr>
  );
}
