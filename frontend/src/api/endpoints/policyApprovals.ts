import { postJsonRes } from "@/api/client";
import type {
  DisableDeviceProfilesBody,
  DisableDeviceProfilesResult,
  PolicyApprovalBody,
  PolicyApprovalResult,
  PolicyDetachBody,
  PolicyDetachResult,
  PolicyRevokeBody,
} from "@/api/types";

const base = (household: string) => `/network/households/${household}/policies`;

/**
 * Temporary approvals and managed disable. Every route needs `network_admin` and CSRF; creating an approval
 * also needs `network_enroll` and the actor's exact live OIDC sign-in. A 409 is stale CAS, an unavailable
 * approval, an invalid transition or no room in the ledger: never treat an error as a save.
 */
export const policyApprovalEndpoints = {
  policyApprovalCreate: (
    household: string,
    body: PolicyApprovalBody,
  ): Promise<PolicyApprovalResult> => postJsonRes(`${base(household)}/approvals`, body),
  policyApprovalRevoke: (
    household: string,
    approvalId: string,
    body: PolicyRevokeBody,
  ): Promise<PolicyApprovalResult> =>
    postJsonRes(`${base(household)}/approvals/${approvalId}/revoke`, body),
  policyApprovalsDetach: (household: string, body: PolicyDetachBody): Promise<PolicyDetachResult> =>
    postJsonRes(`${base(household)}/approvals/detach`, body),
  policyDisableDeviceProfiles: (
    household: string,
    body: DisableDeviceProfilesBody,
  ): Promise<DisableDeviceProfilesResult> =>
    postJsonRes(`${base(household)}/disable-device-profiles`, body),
};
