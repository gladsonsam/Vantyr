import { TableHead, TableHeader, TableRow } from "@vantyr/ui/components/table";

/** A name that takes the room, a detail hidden on phones, a third column, then the row's actions. */
export function ActionTableHeader({
  name,
  detail,
  last,
}: {
  name: string;
  detail: string;
  last: string;
}) {
  return (
    <TableHeader>
      <TableRow className="hover:bg-transparent">
        <TableHead className="w-full">{name}</TableHead>
        <TableHead className="max-sm:hidden">{detail}</TableHead>
        <TableHead>{last}</TableHead>
        <TableHead>
          <span className="sr-only">Actions</span>
        </TableHead>
      </TableRow>
    </TableHeader>
  );
}
