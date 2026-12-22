import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useLocation } from "react-router-dom";
import { z } from "zod";
import { Check, Clock, LogIn, LogOut, RefreshCw } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { familyMemberSchema } from "@/api/endpoints/familyPortal";
import { AuthLayout } from "@/features/auth/AuthLayout";
import { FamilyDevices } from "./FamilyDevices";
import { FamilyWifi } from "./FamilyWifi";

const sessionSchema = z.object({
  home_id: z.uuid(),
  member: familyMemberSchema,
  csrf_token: z.string().regex(/^[A-Za-z0-9_-]{43}$/),
  expires_at: z.string(),
});
type FamilySession = z.infer<typeof sessionSchema>;
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const savedHome = "vantyr.family.home";
function homeFrom(pathname: string) {
  const id = pathname.split("/")[2];
  if (id && uuid.test(id)) return id;
  try {
    const saved = sessionStorage.getItem(savedHome);
    return saved && uuid.test(saved) ? saved : "";
  } catch {
    return "";
  }
}

/** No dashboard auth, fleet providers, analytics or persistent family token store. */
export function FamilyPortalPage() {
  const location = useLocation();
  const home = homeFrom(location.pathname);
  const queryClient = useQueryClient();
  const [actionPending, setActionPending] = useState(false);
  const [actionError, setActionError] = useState("");
  const sessionKey = ["family", "session", home];
  const sessionQuery = useQuery({
    queryKey: sessionKey,
    queryFn: async ({ signal }): Promise<FamilySession | null> => {
      const response = await fetch("/api/family/me", {
        credentials: "same-origin",
        cache: "no-store",
        referrerPolicy: "no-referrer",
        signal,
      });
      if (response.status === 401) return null;
      if (!response.ok) throw new Error("Couldn’t check sign-in. Please try again.");
      const value = sessionSchema.parse(await response.json());
      return home && home !== value.home_id ? null : value;
    },
    retry: false,
    gcTime: 0,
    refetchOnWindowFocus: false,
    refetchInterval: (query) => (query.state.data?.member.state === "pending" ? 5000 : false),
  });
  const session = sessionQuery.data;
  const pending = actionPending || sessionQuery.isPending;
  const error =
    actionError || (sessionQuery.isError ? "Couldn’t check sign-in. Please try again." : "");
  const [wifiExpected] = useState(() => {
    if (new URLSearchParams(location.search).get("wifi") === "join") return true;
    try {
      const stored = JSON.parse(sessionStorage.getItem("vantyr.family.wifi") ?? "null") as unknown;
      return (
        typeof stored === "object" &&
        stored !== null &&
        "home" in stored &&
        stored.home === home &&
        "expiresAt" in stored &&
        typeof stored.expiresAt === "number" &&
        stored.expiresAt > Date.now()
      );
    } catch {
      return false;
    }
  });
  useEffect(() => {
    if (home && new URLSearchParams(location.search).get("wifi") === "join") {
      try {
        sessionStorage.setItem(
          "vantyr.family.wifi",
          JSON.stringify({ home, expiresAt: Date.now() + 600000 }),
        );
      } catch {
        /* The entry cookie, not browser storage, carries authority. */
      }
    }
  }, [home, location.search]);
  useEffect(() => {
    if (!home) return;
    try {
      sessionStorage.setItem(savedHome, home);
    } catch {
      // A blocked browser store does not change the cookie-backed session.
    }
  }, [home]);
  function reload() {
    setActionError("");
    void sessionQuery.refetch();
  }
  async function signOut() {
    if (!session) return;
    setActionPending(true);
    setActionError("");
    try {
      const response = await fetch("/api/family/logout", {
        method: "POST",
        credentials: "same-origin",
        cache: "no-store",
        referrerPolicy: "no-referrer",
        headers: { "X-CSRF-Token": session.csrf_token },
      });
      if (!response.ok) throw new Error("sign-out failed");
      queryClient.setQueryData(sessionKey, null);
      queryClient.removeQueries({ queryKey: ["family", "devices"] });
      queryClient.removeQueries({ queryKey: ["family", "wifi"] });
    } catch {
      setActionError("Couldn’t sign out. Please try again.");
    } finally {
      setActionPending(false);
    }
  }
  return (
    <AuthLayout subtitle="Your family connection">
      <div className="space-y-5 text-center">
        {new URLSearchParams(location.search).get("signin") === "failed" ? (
          <p role="alert" className="text-sm text-destructive">
            Sign-in didn’t finish. Please try again.
          </p>
        ) : null}
        {pending ? (
          <div role="status" className="flex justify-center">
            <Spinner />
            <span className="sr-only">Checking sign-in</span>
          </div>
        ) : session ? (
          <FamilyMemberStatus
            session={session}
            wifiExpected={wifiExpected}
            reload={reload}
            signOut={signOut}
          />
        ) : home ? (
          <>
            <p className="text-sm text-muted-foreground">Use your family login.</p>
            <Button
              className="w-full"
              onClick={() =>
                window.location.assign(`/api/family/${encodeURIComponent(home)}/login`)
              }
            >
              <LogIn className="size-4" aria-hidden="true" />
              Sign in
            </Button>
          </>
        ) : (
          <p className="text-sm text-muted-foreground">
            Ask a parent for your family sign-in link.
          </p>
        )}
        {error ? (
          <div role="alert" className="space-y-3">
            <p className="text-sm text-destructive">{error}</p>
            <Button variant="outline" onClick={reload}>
              Try again
            </Button>
          </div>
        ) : null}
      </div>
    </AuthLayout>
  );
}

function FamilyMemberStatus({
  session,
  wifiExpected,
  reload,
  signOut,
}: {
  session: {
    home_id: string;
    member: {
      id: string;
      display_name: string;
      person_id: string | null;
      revision: number;
      state: "pending" | "approved" | "revoked";
    };
    csrf_token: string;
    expires_at: string;
  };
  wifiExpected: boolean;
  reload: () => void;
  signOut: () => Promise<void>;
}) {
  return (
    <>
      {session.member.state === "approved" ? (
        <Check className="mx-auto size-7 text-primary" aria-hidden="true" />
      ) : (
        <Clock className="mx-auto size-7 text-muted-foreground" aria-hidden="true" />
      )}
      <h2 className="break-words text-lg font-medium">{session.member.display_name}</h2>
      <p className="text-sm text-muted-foreground">
        {session.member.state === "approved"
          ? "A parent approved you"
          : "Waiting for a parent to approve you"}
      </p>
      {session.member.state === "approved" ? (
        <>
          <FamilyWifi csrf={session.csrf_token} expected={wifiExpected} />
          <FamilyDevices csrf={session.csrf_token} />
        </>
      ) : null}
      <div className="flex flex-wrap justify-center gap-2">
        {/* Once approved, the device list has its own refresh. */}
        {session.member.state === "approved" ? null : (
          <Button variant="outline" onClick={reload}>
            <RefreshCw className="size-4" aria-hidden="true" />
            Refresh
          </Button>
        )}
        <Button variant="ghost" onClick={() => void signOut()}>
          <LogOut className="size-4" aria-hidden="true" />
          Sign out
        </Button>
      </div>
    </>
  );
}
