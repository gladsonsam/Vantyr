/**
 * Proxy sign-in management (`/api/network/households/{hid}/proxy/...`), from the server's
 * `proxy_dto.rs`. Credentials here are personal-device sign-in evidence only: not a gateway token, a
 * setup grant or HTTPS-inspection trust. `network_coverage` stays "unverified" on every response.
 */

/** One credential. Field names are camelCase on the wire. */
export interface ProxyCredentialRow {
  id: string;
  label: string;
  personId: string;
  personLabel: string;
  deviceId: string;
  createdAt: string;
  expiresAt: string;
  lastUsedAt: string | null;
  revoked: boolean;
  revokedAt: string | null;
  scopes: string[];
}

export interface ProxySessionRow {
  id: string;
  credentialId: string;
  deviceId: string;
  personId: string;
  personLabel: string;
  startedAt: string;
  lastActiveAt: string;
  expiresAt: string;
  revoked: boolean;
}

/** `GET .../proxy/access`. Enrollment is unavailable until someone has an active sign-in. */
export interface ProxyAccessResponse {
  credentials: ProxyCredentialRow[];
  sessions: ProxySessionRow[];
  enrollment: { available: true } | { available: false; reason: string };
  network_coverage: "unverified";
}

/** `POST .../proxy/credentials`. `device_id` is required in practice: only personal devices are issued. */
export interface ProxyIssueBody {
  person_id: string;
  device_id: string | null;
  label: string;
  expires_in_hours: number;
  scopes?: string[];
}

/** The secret is returned once here and never again. */
export interface ProxyIssueResponse {
  credential: ProxyCredentialRow;
  secret: string;
  expires_at: string;
  network_coverage: "unverified";
  note: string;
}

export interface ProxyRevokeResponse {
  ok: true;
  scope: string;
  /** An established opaque CONNECT tunnel is not closed retroactively. */
  live_tunnel_note?: string;
}

export interface ProxyRevokeAllResponse {
  ok: true;
  revoked: number;
  scope: string;
}
