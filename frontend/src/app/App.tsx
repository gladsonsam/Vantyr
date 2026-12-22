import { Fragment, lazy, Suspense } from "react";
import { useLocation } from "react-router-dom";
import { ErrorBoundary } from "@/components/common/ErrorBoundary";
import { AgentsProvider } from "@/app/providers/AgentsProvider";
import { NotificationsProvider } from "@/app/providers/NotificationsProvider";
import { QueryProvider } from "@/app/providers/QueryProvider";
import { SessionProvider } from "@/app/providers/SessionProvider";
import { ThemeProvider } from "@/app/providers/ThemeProvider";
import { useSession } from "@/app/providers/useSession";
import { WakeProvider } from "@/features/devices/wake/WakeProvider";
import { AppRoutes } from "./router";
import { LoadShell } from "@/app/shell/LoadShell";

/**
 * The one place that knows about demo mode: demo builds replace the REST client with a fake
 * server and wrap the app in the demo's adapters (simulated desktop, fleet feed, terminal,
 * clipboard, recall evidence). The demo is loaded on demand, so it is not part of real builds.
 */
const Environment =
  import.meta.env.VITE_VANTYR_DEMO_MODE === "true"
    ? lazy(() => import("@/demo/loadDemoEnvironment").then((demo) => demo.loadDemoEnvironment()))
    : Fragment;

const LoginPage = lazy(() =>
  import("@/features/auth/LoginPage").then((m) => ({ default: m.LoginPage })),
);
const PhoneSetupPage = lazy(() =>
  import("@/features/network/proxy/PhoneSetupPage").then((m) => ({ default: m.PhoneSetupPage })),
);

const FamilyPortalPage = lazy(() =>
  import("@/features/network/family/FamilyPortalPage").then((m) => ({
    default: m.FamilyPortalPage,
  })),
);

export function App() {
  const location = useLocation();
  if (/^\/family(?:\/[0-9a-f-]+)?\/?$/i.test(location.pathname)) {
    return (
      <ThemeProvider>
        <ErrorBoundary resetKey={location.pathname} label="family sign-in">
          <Suspense fallback={<LoadShell label="Opening family sign-in…" />}>
            <QueryProvider key={location.pathname}>
              <FamilyPortalPage />
            </QueryProvider>
          </Suspense>
        </ErrorBoundary>
      </ThemeProvider>
    );
  }
  if (location.pathname.replace(/\/$/, "") === "/network/device-setup") {
    return (
      <ThemeProvider>
        <ErrorBoundary resetKey={location.pathname} label="phone setup">
          <Suspense fallback={<LoadShell label="Opening phone setup…" />}>
            <QueryProvider key={location.key}>
              <PhoneSetupPage />
            </QueryProvider>
          </Suspense>
        </ErrorBoundary>
      </ThemeProvider>
    );
  }
  return (
    <Suspense fallback={null}>
      <Environment>
        <ThemeProvider>
          <QueryProvider>
            <SessionProvider>
              <NotificationsProvider>
                <AgentsProvider>
                  <WakeProvider>
                    <Dashboard />
                  </WakeProvider>
                </AgentsProvider>
              </NotificationsProvider>
            </SessionProvider>
          </QueryProvider>
        </ThemeProvider>
      </Environment>
    </Suspense>
  );
}

/** Auth gate: boot loader, then the login page or the signed-in routes. */
function Dashboard() {
  const { authenticated, completeLogin } = useSession();
  const location = useLocation();

  if (authenticated === null) {
    return <LoadShell />;
  }

  if (!authenticated) {
    return (
      <Suspense fallback={<LoadShell label="Loading sign-in…" />}>
        <LoginPage onLoginSuccess={completeLogin} />
      </Suspense>
    );
  }

  return (
    <ErrorBoundary resetKey={location.pathname} label="route">
      <Suspense fallback={<LoadShell label="Loading page…" />}>
        <AppRoutes />
      </Suspense>
    </ErrorBoundary>
  );
}
