-- Migration 0087: durable, precise current-scope origin linkage for proxy
-- sign-in credentials and single-use evidence.
--
-- Additive and latest. Migration 0083 is immutable and untouched; 0081, 0082,
-- 0085 and 0086 are reserved and untouched. No CA/PKI, DNS, router, gateway,
-- audit or enrollment table is altered. Only three nullable columns are added
-- to each of two existing proxy tables, plus immutable-id foreign keys and
-- indexes.
--
-- WHY: the 0083 rows can identify a person, device and binding generation, but
-- not the EXACT originating OIDC sign-in. Without that pin, ending a verified
-- session and signing in again later (same person, device and generation) can
-- leave an old, unconsumed receipt looking current. Every authority reference
-- here is therefore a durable immutable id. Mutable state (generation, status,
-- device kind, assignment, expiry, revocation) is NEVER stored as a reference
-- and is always re-read under the household lock at issue and consumption.
--
-- RECOVERY: all new columns are NULLABLE and are NOT backfilled. A pre-0087
-- credential or receipt has NULL origin refs and denies closed; no identity is
-- reconstructed from a person label, device, generation or any later sign-in.
-- An operator must explicitly revoke and reissue affected credentials; old
-- audit rows are preserved. New issuance and evidence pin all three refs.

ALTER TABLE network_proxy_credentials
    ADD COLUMN IF NOT EXISTS origin_session_id   UUID NULL,
    ADD COLUMN IF NOT EXISTS binding_id          UUID NULL,
    ADD COLUMN IF NOT EXISTS device_enrollment_id UUID NULL;

ALTER TABLE network_proxy_session_evidence
    ADD COLUMN IF NOT EXISTS origin_session_id   UUID NULL,
    ADD COLUMN IF NOT EXISTS binding_id          UUID NULL,
    ADD COLUMN IF NOT EXISTS device_enrollment_id UUID NULL;

-- Immutable id + household references only. The generation on each origin is
-- deliberately NOT part of any foreign key: binding and enrollment generation
-- is mutated on revoke/remap, and a mutable-target FK would either block those
-- operations or cascade away the pinned value. The pinned generation is stored
-- in the existing binding_generation column and compared to the CURRENT value
-- inside the locked authority check. ON DELETE SET NULL names only the origin
-- column (household_id is NOT NULL) so enrollment retention can still reclaim
-- old verified sessions; a NULL origin then fails closed at consume.
ALTER TABLE network_proxy_credentials
    ADD CONSTRAINT fk_proxy_credentials_origin_session
        FOREIGN KEY (origin_session_id, household_id)
        REFERENCES network_verified_sessions(id, household_id)
        ON DELETE SET NULL (origin_session_id),
    ADD CONSTRAINT fk_proxy_credentials_origin_binding
        FOREIGN KEY (binding_id, household_id)
        REFERENCES network_principal_bindings(id, household_id)
        ON DELETE SET NULL (binding_id),
    ADD CONSTRAINT fk_proxy_credentials_origin_enrollment
        FOREIGN KEY (device_enrollment_id, household_id)
        REFERENCES network_device_enrollments(id, household_id)
        ON DELETE SET NULL (device_enrollment_id);

ALTER TABLE network_proxy_session_evidence
    ADD CONSTRAINT fk_proxy_evidence_origin_session
        FOREIGN KEY (origin_session_id, household_id)
        REFERENCES network_verified_sessions(id, household_id)
        ON DELETE SET NULL (origin_session_id),
    ADD CONSTRAINT fk_proxy_evidence_origin_binding
        FOREIGN KEY (binding_id, household_id)
        REFERENCES network_principal_bindings(id, household_id)
        ON DELETE SET NULL (binding_id),
    ADD CONSTRAINT fk_proxy_evidence_origin_enrollment
        FOREIGN KEY (device_enrollment_id, household_id)
        REFERENCES network_device_enrollments(id, household_id)
        ON DELETE SET NULL (device_enrollment_id);

CREATE INDEX IF NOT EXISTS idx_proxy_credentials_origin_session
    ON network_proxy_credentials (household_id, origin_session_id);
CREATE INDEX IF NOT EXISTS idx_proxy_evidence_origin_session
    ON network_proxy_session_evidence (household_id, origin_session_id);

COMMENT ON COLUMN network_proxy_credentials.origin_session_id IS
    'Immutable id of the exact OIDC verified session that authorised issuance; never substituted by a later sign-in.';
COMMENT ON COLUMN network_proxy_credentials.binding_id IS
    'Immutable principal binding id at issuance; the current generation is compared, never referenced by a mutable FK.';
COMMENT ON COLUMN network_proxy_credentials.device_enrollment_id IS
    'Immutable device enrollment id at issuance; current status/device kind are re-read under the household lock.';
COMMENT ON COLUMN network_proxy_session_evidence.origin_session_id IS
    'Exact originating verified session pinned at evidence issuance; ending or remapping it denies an unconsumed receipt.';
COMMENT ON COLUMN network_proxy_session_evidence.binding_id IS
    'Exact principal binding pinned at evidence issuance; a later binding for the same person cannot revive this receipt.';
COMMENT ON COLUMN network_proxy_session_evidence.device_enrollment_id IS
    'Exact device enrollment pinned at evidence issuance; device end or shared flip denies an unconsumed receipt.';
