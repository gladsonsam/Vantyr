import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Button } from "@vantyr/ui/components/button";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@vantyr/ui/components/table";
import { networkQueries } from "@/api/queries/network";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { reportedRevisionLabel } from "./gatewayStatusLib";

const STEP = 10;

/** Recent check-ins, newest first: which policy it ran each time, and anything that failed. */
export function GatewayReportsSection({
  household,
  gatewayId,
}: {
  household: string;
  gatewayId: string;
}) {
  const [limit, setLimit] = useState(STEP);
  const query = useQuery(networkQueries.gatewayReports(household, gatewayId, { limit }));
  const reports = query.data?.reports ?? [];
  const anyFailure = reports.some((report) => report.failure);
  if (query.isError) {
    return <LoadFailedCard message="Couldn’t load reports" onRetry={() => void query.refetch()} />;
  }
  return (
    <SectionCard rows title="Recent reports">
      {reports.length === 0 ? (
        <SectionEmpty>{query.isPending ? "Loading…" : "Nothing reported yet"}</SectionEmpty>
      ) : (
        <Table className="[&_td]:px-5 [&_th]:px-5">
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead>Policy running</TableHead>
              {anyFailure ? <TableHead className="w-full">Problem</TableHead> : null}
              <TableHead className="text-right">Reported</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {reports.map((report) => (
              <TableRow key={report.id}>
                <TableCell>{reportedRevisionLabel(report.applied_revision)}</TableCell>
                {anyFailure ? (
                  <TableCell
                    className="max-w-0 truncate text-destructive"
                    title={report.failure ?? undefined}
                  >
                    {report.failure}
                  </TableCell>
                ) : null}
                <TableCell className="text-right text-muted-foreground">
                  <TimeAgo iso={report.reported_at} />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
      {reports.length >= limit ? (
        <div className="flex justify-center px-5 py-2">
          <Button variant="ghost" size="sm" onClick={() => setLimit(limit + STEP)}>
            Load more
          </Button>
        </div>
      ) : null}
    </SectionCard>
  );
}
