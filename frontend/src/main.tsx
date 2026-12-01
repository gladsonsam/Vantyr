import { StrictMode } from "react";
import { LazyMotion, domAnimation } from "motion/react";
import { createRoot } from "react-dom/client";
import { Root } from "@/app/Root";
import { ErrorBoundary } from "@/components/common/ErrorBoundary";
import { registerServiceWorker } from "@/lib/pwa";
// App base styles (body background/type, keyframes, scrollbars).
import "@/styles/index.css";
// Tailwind v4 + shadcn/ui (Base UI) tokens for the redesigned dashboard.
import "@/styles/ui.css";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <ErrorBoundary label="app-root">
      <LazyMotion features={domAnimation}>
        <Root />
      </LazyMotion>
    </ErrorBoundary>
  </StrictMode>,
);

// Register the PWA service worker (installable app + Web Push). No-ops where
// service workers aren't available (e.g. insecure non-localhost origins).
registerServiceWorker();
