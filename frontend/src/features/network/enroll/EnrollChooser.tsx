import { useState, type FormEvent } from "react";
import { ChevronRight, ShieldOff } from "lucide-react";
import { Link, Navigate, useNavigate } from "react-router-dom";
import { isApiError } from "@/api";
import { useEnrollmentContexts } from "@/api/queries/network";
import { Button } from "@vantyr/ui/components/button";
import { Input } from "@vantyr/ui/components/input";
import { usePageHeader } from "@/app/shell/usePageHeader";
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard } from "@/components/common/SectionCard";
import { PageLoading } from "@/features/network/components/PageLoading";

/** Accepts a pasted enrollment link or a bare household id. */
function householdFromInput(raw: string): string | null {
  const text = raw.trim();
  if (!text) return null;
  const match = /\/network\/enroll\/([^/?#\s]+)/.exec(text);
  const id = match ? match[1] : text;
  return /^[\w-]+$/.test(id) ? id : null;
}

function PasteLinkForm() {
  const navigate = useNavigate();
  const [value, setValue] = useState("");
  const id = householdFromInput(value);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (id) navigate(`/network/enroll/${encodeURIComponent(id)}`);
  };
  return (
    <form onSubmit={submit} className="flex gap-3">
      <Input
        value={value}
        onChange={(event) => setValue(event.target.value)}
        placeholder="Paste a setup link"
        aria-label="Setup link"
      />
      <Button type="submit" disabled={!id}>
        Open
      </Button>
    </form>
  );
}

/**
 * Entry for people who can only enroll devices: lists the households they are mapped to. It is
 * outside the administrator-gated Network layout and grants nothing by itself.
 */
export function EnrollChooser() {
  usePageHeader({
    title: "Set up your devices",
  });
  const query = useEnrollmentContexts();

  if (query.isPending) return <PageLoading />;
  if (query.isError) {
    const status = isApiError(query.error) ? query.error.status : 0;
    if (status === 401)
      return (
        <EmptyState title="Sign in to set up a device" icon={<ShieldOff />} iconVariant="icon" />
      );
    return (
      <LoadFailedCard message="Couldn’t load your homes" onRetry={() => void query.refetch()} />
    );
  }

  const { contexts, has_more } = query.data;
  if (contexts.length === 1 && !has_more) {
    return (
      <Navigate to={`/network/enroll/${encodeURIComponent(contexts[0].household_id)}`} replace />
    );
  }

  if (contexts.length === 0) {
    return (
      <div className="mx-auto w-full max-w-3xl space-y-6">
        <EmptyState
          title="You can’t set up devices yet"
          description="Ask whoever runs your home network to give you access."
          icon={<ShieldOff />}
          iconVariant="icon"
        />
        <SectionCard title="Have a setup link?">
          <PasteLinkForm />
        </SectionCard>
      </div>
    );
  }

  return (
    <div className="mx-auto w-full max-w-3xl space-y-6">
      <SectionCard rows title="Choose a home">
        {contexts.map((c) => (
          <Link
            key={`${c.household_id}:${c.binding_id}`}
            to={`/network/enroll/${encodeURIComponent(c.household_id)}`}
            className="flex min-h-13 items-center gap-4 px-5 py-2 text-sm outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
          >
            <span className="min-w-0 flex-1 truncate font-medium">
              {c.household_name || "Unnamed home"}
            </span>
            <span className="min-w-0 truncate text-muted-foreground">{c.person_display_name}</span>
            <ChevronRight className="size-4 text-muted-foreground" aria-hidden="true" />
          </Link>
        ))}
      </SectionCard>
      {has_more ? (
        <SectionCard title="Not in the list?">
          <PasteLinkForm />
        </SectionCard>
      ) : null}
    </div>
  );
}
