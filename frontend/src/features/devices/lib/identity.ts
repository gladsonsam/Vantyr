import type { NetworkConnectionKind } from "@/api/types";

export const CONNECTION_LABEL: Record<NetworkConnectionKind, string> = {
  agent: "Agent",
  dns: "DNS",
  proxy: "Proxy",
};
