import { useHref } from "react-router-dom";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { SectionCard } from "@/components/common/SectionCard";

function LinkRow({ label, path }: { label: string; path: string }) {
  const url = new URL(useHref(path), window.location.origin).href;
  return (
    <div className="flex min-h-13 items-center gap-4 px-5 py-2 text-sm">
      <span className="shrink-0 font-medium">{label}</span>
      <span className="min-w-0 flex-1 truncate text-muted-foreground" title={url}>
        {url}
      </span>
      <CopyTextButton text={url} label="Copy link" />
    </div>
  );
}

/** The links people open to set up their own devices. */
export function EnrollmentLinkSection({ household }: { household: string }) {
  return (
    <SectionCard
      rows
      title="Setup links"
      help="A link only works for someone who can set up devices and has a linked account."
    >
      <LinkRow label="This home" path={`/network/enroll/${household}`} />
      <LinkRow label="Any home" path="/network/enroll" />
    </SectionCard>
  );
}
