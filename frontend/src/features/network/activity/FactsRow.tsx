/** What an opened row shows: every recorded fact, named, across the width of the table. */
export function FactsRow({
  id,
  span,
  facts,
}: {
  id: string;
  span: number;
  facts: [label: string, value: string][];
}) {
  return (
    <tr id={id} className="bg-muted/20">
      <td colSpan={span} className="px-5 py-4">
        <dl className="grid gap-x-8 gap-y-3 sm:grid-cols-2 xl:grid-cols-4">
          {facts.map(([label, value]) => (
            <div key={label} className="min-w-0">
              <dt className="text-xs text-muted-foreground">{label}</dt>
              <dd className="break-words">{value}</dd>
            </div>
          ))}
        </dl>
      </td>
    </tr>
  );
}
