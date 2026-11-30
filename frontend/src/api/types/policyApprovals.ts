import type {
  NetworkPolicyException,
  NetworkPolicyExceptionScope,
  NetworkPolicyRule,
} from "./network";

/**
 * Temporary approvals and managed disable, from the accepted policy authoring contract
 * (`/api/network/households/{hid}/policies/...`). Every response describes a SAVED proposal: nothing here
 * pins a gateway, applies or enforces anything, proves a person, or means traffic is covered. All bodies
 * are closed (unknown fields are a 400).
 */

/**
 * `POST policies/approvals`. Needs `network_admin` AND `network_enroll`, and the actor's exact live OIDC
 * sign-in with a valid personal-device binding. `origin_session_id` is the id of the actor's current
 * network verified session (the enrollment session's `id`), never the dashboard session id.
 */
export interface PolicyApprovalBody {
  origin_session_id: string;
  scope: NetworkPolicyExceptionScope;
  /** 1..=128 rules. HTTP method constraints are not supported and must not be sent. */
  rules: NetworkPolicyRule[];
  /** 1..=86400 seconds, capped by the origin session's remaining lifetime. */
  duration_secs: number;
  /** Required: the revision this was composed against. */
  expected_revision: number;
}

export interface PolicyApprovalResult {
  approval_id: string;
  revision: number;
  body_sha256: string;
  status: "saved";
  /** False when the approval changed only the ledger (for example a repeated revoke). */
  policy_changed: boolean;
  ledger_changed: boolean;
}

/** `POST policies/approvals/{id}/revoke`. A repeat is a no-op that keeps the revision and first revocation. */
export interface PolicyRevokeBody {
  expected_revision: number;
}

/** `POST policies/approvals/detach`: removes only unusable (expired, revoked or unavailable) references. */
export interface PolicyDetachBody {
  expected_revision: number;
  /** 1..=64 unique approval ids. */
  approval_ids: string[];
}

export interface PolicyDetachResult {
  revision: number;
  body_sha256: string;
  status: "saved";
  detached_ids: string[];
  policy_changed: boolean;
}

/** `POST policies/disable-device-profiles`. */
export interface DisableDeviceProfilesBody {
  expected_revision: number;
  /** The revision whose content is restored (the current head, or an already unmanaged earlier one). */
  source_revision: number;
  intent: "disable_managed_device_profile_selection";
}

export interface DisableDeviceProfilesResult {
  revision: number;
  body_sha256: string;
  status: "saved";
  source_revision: number;
  operation: string;
  /** Fields the disable changed, for example `device_profile_assignments`. */
  changed_fields: string[];
  /** Gateways whose desired revision is still an older managed one. Disabling does not repin them. */
  gateways_still_pinned_to_managed: string[];
}

export type { NetworkPolicyException };
