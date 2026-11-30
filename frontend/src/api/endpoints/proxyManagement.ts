import { delJson, get, postJsonRes } from "@/api/client";
import type {
  ProxyAccessResponse,
  ProxyIssueBody,
  ProxyIssueResponse,
  ProxyRevokeAllResponse,
  ProxyRevokeResponse,
} from "@/api/types";

const base = (household: string) => `/network/households/${household}/proxy`;

/** Proxy sign-in credentials and sessions. Every route needs `network_admin` and, for writes, CSRF. */
export const proxyManagementEndpoints = {
  proxyAccess: (household: string): Promise<ProxyAccessResponse> =>
    get(`${base(household)}/access`),
  /** The plaintext secret is in this response only. */
  proxyCredentialIssue: (household: string, body: ProxyIssueBody): Promise<ProxyIssueResponse> =>
    postJsonRes(`${base(household)}/credentials`, body),
  /** Blocks new requests once workers sync; an established CONNECT tunnel is not closed. */
  proxyCredentialRevoke: (household: string, credential: string): Promise<ProxyRevokeResponse> =>
    delJson(`${base(household)}/credentials/${credential}`),
  proxyCredentialsRevokeAll: (
    household: string,
    personId: string,
  ): Promise<ProxyRevokeAllResponse> =>
    postJsonRes(`${base(household)}/credentials/revoke-all`, { person_id: personId }),
  proxySessionEnd: (household: string, session: string): Promise<{ ok: true; evidence: string }> =>
    delJson(`${base(household)}/sessions/${session}`),
};
