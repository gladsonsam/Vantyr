import { useEffect, useState } from "react";
import { useLocation } from "react-router-dom";
import { z } from "zod";
import { Check, Clock, LogIn, LogOut, RefreshCw } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { familyMemberSchema } from "@/api/endpoints/familyPortal";
import { AuthLayout } from "@/features/auth/AuthLayout";
import { FamilyDevices } from "./FamilyDevices";
import { FamilyWifi } from "./FamilyWifi";
import { FamilyPersonalWifi } from "./FamilyPersonalWifi";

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
  const [session, setSession] = useState<FamilySession | null>(null);
  const [pending, setPending] = useState(true);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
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
    if (home) {
      try {
        sessionStorage.setItem(savedHome, home);
      } catch {
        /* sign-in does not depend on browser storage */
      }
    }
    const controller = new AbortController();
    void (async () => {
      try {
        const response = await fetch("/api/family/me", {
          credentials: "same-origin",
          cache: "no-store",
          referrerPolicy: "no-referrer",
          signal: controller.signal,
        });
        if (response.status === 401) {
          if (!controller.signal.aborted) {
            setSession(null);
            setError("");
          }
          return;
        }
        if (!response.ok) throw new Error("Couldn’t check sign-in. Please try again.");
        const value = sessionSchema.parse(await response.json());
        if (!controller.signal.aborted) {
          setSession(home && home !== value.home_id ? null : value);
          setError("");
        }
      } catch {
        if (!controller.signal.aborted) setError("Couldn’t check sign-in. Please try again.");
      } finally {
        if (!controller.signal.aborted) setPending(false);
      }
    })();
    return () => controller.abort();
  }, [home, refresh]);
  useEffect(() => {
    if (session?.member.state !== "pending") return;
    const timer = window.setInterval(() => setRefresh((n) => n + 1), 5000);
    return () => window.clearInterval(timer);
  }, [session?.member.state]);
  function reload() {
    setPending(true);
    setError("");
    setRefresh((n) => n + 1);
  }
  async function signOut() {
    if (!session) return;
    setPending(true);
    setError("");
    try {
      const response = await fetch("/api/family/logout", {
        method: "POST",
        credentials: "same-origin",
        cache: "no-store",
        referrerPolicy: "no-referrer",
        headers: { "X-CSRF-Token": session.csrf_token },
      });
      if (!response.ok) throw new Error("sign-out failed");
      setSession(null);
    } catch {
      setError("Couldn’t sign out. Please try again.");
    } finally {
      setPending(false);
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
          <>
            {session.member.state === "approved" ? (
              <Check className="mx-auto size-7 text-primary" aria-hidden="true" />
            ) : (
              <Clock className="mx-auto size-7 text-muted-foreground" aria-hidden="true" />
            )}
            <h2 className="break-words text-lg font-medium">{session.member.display_name}</h2>
            <p className="text-sm text-muted-foreground">
              {session.member.state === "approved"
                ? "Family access approved"
                : "Waiting for a parent’s approval"}
            </p>
            {session.member.state === "approved" ? (
              <>
                <FamilyWifi csrf={session.csrf_token} expected={wifiExpected} />
                <FamilyPersonalWifi />
                <FamilyDevices csrf={session.csrf_token} />
              </>
            ) : null}
            <div className="flex flex-wrap justify-center gap-2">
              <Button variant="outline" onClick={reload}>
                <RefreshCw className="size-4" aria-hidden="true" />
                Refresh
              </Button>
              <Button variant="ghost" onClick={() => void signOut()}>
                <LogOut className="size-4" aria-hidden="true" />
                Sign out
              </Button>
            </div>
          </>
        ) : home ? (
          <>
            <p className="text-sm text-muted-foreground">Use your family’s existing login.</p>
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
            Open the family sign-in link shared by a parent.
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
