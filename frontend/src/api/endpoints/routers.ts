import { get, patchJson, postJsonRes } from "@/api/client";

export type RouterCertificateReview = {
  base_url: string;
  connect_ip: string | null;
  sha256: string;
  names: string[];
  expires_at: string;
  certificate_pem: string;
  requires_approval: boolean;
  usable: boolean;
};
export type RouterConnection = {
  id: string;
  label: string;
  base_url: string;
  site_allowlist: string[];
  revision: number;
  auth_kind?: "session" | "api_key";
};
export type RouterSite = { id: string; name: string };
export type RouterNetwork = { id: string; name: string; enabled: boolean; management: string };
export type RouterClient = {
  id: string;
  label: string;
  client_addr: string | null;
  canonical_key: string | null;
  observation: "router";
  person_id: null;
};
export type RouterOperation = {
  id: string;
  kind: "apply" | "verify" | "rollback";
  state:
    | "running"
    | "applied_verified"
    | "already_applied"
    | "restored_verified"
    | "already_restored"
    | "uncertain"
    | "rejected";
  reason_code: string | null;
};
export type RouterPreview = {
  id: string;
  connection_revision: number;
  plan: {
    identity: { site_id: string };
    disposition: "ready" | "needs_manual" | "unsupported" | "unknown";
    expires_at: string;
    selected_network_ids: string[];
    changes: { network_id: string; field_path: string; before: unknown; proposed: unknown }[];
    manual_steps: string[];
  };
};
export type RouterPlanHistory = {
  id: string;
  created_at: string;
  operation: RouterOperation | null;
};
const base = (home: string, router?: string) =>
  `/network/households/${encodeURIComponent(home)}/controllers${router ? `/${encodeURIComponent(router)}` : ""}`;

export const routerEndpoints = {
  networkRouterCertificate: (home: string, baseUrl: string): Promise<RouterCertificateReview> =>
    postJsonRes(`${base(home)}/certificate`, { base_url: baseUrl }),
  networkRouters: (home: string): Promise<{ connections: RouterConnection[] }> => get(base(home)),
  networkRouterConnect: (
    home: string,
    body: {
      label: string;
      base_url: string;
      auth_kind: "session" | "api_key";
      api_key?: string;
      username?: string;
      password?: string;
      connect_ip?: string;
      allow_hostname: boolean;
      trusted_ca_pem?: string;
    },
  ): Promise<{ connection: RouterConnection; sites: RouterSite[] }> =>
    postJsonRes(base(home), body),
  networkRouterDiscover: (home: string, router: string): Promise<{ sites: RouterSite[] }> =>
    get(`${base(home, router)}/discovery`),
  networkRouterSelectSite: (
    home: string,
    router: string,
    body: { expected_revision: number; site_ids: string[] },
  ): Promise<{ connection: RouterConnection }> => patchJson(`${base(home, router)}/sites`, body),
  networkRouterReplaceCredential: (
    home: string,
    router: string,
    body: { expected_revision: number; api_key?: string; username?: string; password?: string },
  ): Promise<{ connection: RouterConnection; credential_verified: boolean }> =>
    postJsonRes(`${base(home, router)}/credential`, body),
  networkRouterNetworks: (
    home: string,
    router: string,
    site: string,
  ): Promise<{ networks: RouterNetwork[] }> =>
    get(`${base(home, router)}/sites/${encodeURIComponent(site)}/networks`),
  networkRouterClients: (
    home: string,
    router: string,
    site: string,
  ): Promise<{ clients: RouterClient[] }> =>
    get(`${base(home, router)}/sites/${encodeURIComponent(site)}/clients`),
  networkRouterPreview: (
    home: string,
    router: string,
    body: { expected_revision: number; site_id: string; network_id: string },
  ): Promise<RouterPreview> => postJsonRes(`${base(home, router)}/plans`, body),
  networkRouterPlan: (home: string, router: string, plan: string): Promise<RouterPreview> =>
    get(`${base(home, router)}/plans/${encodeURIComponent(plan)}`),
  networkRouterHistory: (home: string, router: string): Promise<{ plans: RouterPlanHistory[] }> =>
    get(`${base(home, router)}/plans`),
  networkRouterChange: (
    home: string,
    router: string,
    action: "apply" | "verify" | "rollback",
    body: { plan_id: string; request_id: string; approved: boolean },
  ): Promise<{ operation: RouterOperation }> =>
    postJsonRes(`${base(home, router)}/${action}`, body),
};
