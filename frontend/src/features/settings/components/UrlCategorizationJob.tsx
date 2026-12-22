import { urlCatJobProgress, type UrlCategorizationStatus } from "../hooks/useUrlCategorization";

const MB = 1024 * 1024;

/** Progress of a running UT1 list download / import (the status is re-read every few seconds meanwhile). */
export function UrlCategorizationJob({ status }: { status: UrlCategorizationStatus }) {
  const job = status.job;
  const progress = urlCatJobProgress(status);
  const known = !!job?.bytes_total && job.bytes_total > 0;
  const done = Math.floor((job?.bytes_done ?? 0) / MB);
  return (
    <div className="flex items-center gap-4 px-5 py-3 text-sm">
      <span role="status" title={job?.message || undefined} className="shrink-0 text-info">
        {job?.state === "downloading" ? "Downloading" : "Importing"}
      </span>
      <div
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={known ? Math.round(progress) : undefined}
        aria-label="List download progress"
        className="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-muted"
      >
        <div
          className="h-full rounded-full bg-primary transition-[width]"
          style={{ width: `${progress}%` }}
        />
      </div>
      <span className="shrink-0 text-muted-foreground tabular-nums">
        {known ? `${done} of ${Math.floor((job.bytes_total ?? 0) / MB)} MB` : `${done} MB`}
      </span>
    </div>
  );
}
