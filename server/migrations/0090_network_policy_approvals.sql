-- Migration 0090: durable, bounded approval ledger for network policy
-- exception grants.
--
-- Additive: creates one new table, one immutability trigger and its indexes.
-- No existing table, constraint, checksum or policy/exception contract is
-- altered. Nothing here reads or writes agent tokens, gateway credentials,
-- DNS or router state, or audit data.
--
-- A row is a durable record of one approved Exception grant. It is not proof
-- that the approval was authorized or that any rule was put into effect. The
-- service validates the exact originating session, binding generation and
-- enrollment/assignment under the household lock before inserting, and
-- interprets expiry and revocation when reading. Identity and origin ids are
-- stored as immutable values, never as independently verifiable claims.
--
-- Only the household foreign key cascades. No other foreign key is added, so
-- deleting a person, dashboard user, session, binding, enrollment or device
-- cannot erase or rewrite an early tombstone. Revoked rows are retained until
-- their hard expiry. There is deliberately no delete trigger: household
-- cascade removal must stay possible.

CREATE TABLE IF NOT EXISTS network_policy_approvals (
    household_id           UUID        NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    id                     UUID        NOT NULL,
    -- Canonical serde bytes of the single approved Exception, stored exactly
    -- as hashed. The digest is a content check, not a signature.
    payload                BYTEA       NOT NULL,
    payload_sha256         TEXT        NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    approver_person_id     UUID        NOT NULL,
    actor_dashboard_user_id UUID       NOT NULL,
    dashboard_session_id   BIGINT      NOT NULL CHECK (dashboard_session_id > 0),
    origin_session_id      UUID        NOT NULL,
    binding_id             UUID        NOT NULL,
    binding_generation     BIGINT      NOT NULL CHECK (binding_generation > 0),
    device_enrollment_id   UUID        NOT NULL,
    origin_device_id       UUID        NOT NULL,
    approved_at            TIMESTAMPTZ NOT NULL,
    hard_expires_at        TIMESTAMPTZ NOT NULL,
    revoked_at             TIMESTAMPTZ NULL,
    revoked_by             UUID        NULL,
    PRIMARY KEY (household_id, id),
    CONSTRAINT network_policy_approvals_payload_bounded
        CHECK (octet_length(payload) BETWEEN 1 AND 65536),
    CONSTRAINT network_policy_approvals_window_bounded
        CHECK (hard_expires_at > approved_at
               AND hard_expires_at <= approved_at + interval '24 hours'),
    CONSTRAINT network_policy_approvals_revocation_pair
        CHECK ((revoked_at IS NULL) = (revoked_by IS NULL)),
    CONSTRAINT network_policy_approvals_revocation_not_backdated
        CHECK (revoked_at IS NULL OR revoked_at >= approved_at)
);

-- The payload and every origin/date field are immutable. Only the first
-- revocation may write revoked_at and revoked_by, and an unchanged row is a
-- harmless no-op. The trigger runs on UPDATE only, so household cascade
-- removal is never obstructed.
CREATE OR REPLACE FUNCTION network_policy_approvals_guard_update() RETURNS trigger AS $$
BEGIN
    IF NEW IS NOT DISTINCT FROM OLD THEN
        RETURN NEW;
    END IF;

    IF OLD.revoked_at IS NOT NULL THEN
        RAISE EXCEPTION 'network policy approval revocation is immutable';
    END IF;

    IF NEW.revoked_at IS NULL OR NEW.revoked_by IS NULL THEN
        RAISE EXCEPTION 'network policy approval revocation requires time and actor';
    END IF;

    IF NEW.household_id IS DISTINCT FROM OLD.household_id
       OR NEW.id IS DISTINCT FROM OLD.id
       OR NEW.payload IS DISTINCT FROM OLD.payload
       OR NEW.payload_sha256 IS DISTINCT FROM OLD.payload_sha256
       OR NEW.approver_person_id IS DISTINCT FROM OLD.approver_person_id
       OR NEW.actor_dashboard_user_id IS DISTINCT FROM OLD.actor_dashboard_user_id
       OR NEW.dashboard_session_id IS DISTINCT FROM OLD.dashboard_session_id
       OR NEW.origin_session_id IS DISTINCT FROM OLD.origin_session_id
       OR NEW.binding_id IS DISTINCT FROM OLD.binding_id
       OR NEW.binding_generation IS DISTINCT FROM OLD.binding_generation
       OR NEW.device_enrollment_id IS DISTINCT FROM OLD.device_enrollment_id
       OR NEW.origin_device_id IS DISTINCT FROM OLD.origin_device_id
       OR NEW.approved_at IS DISTINCT FROM OLD.approved_at
       OR NEW.hard_expires_at IS DISTINCT FROM OLD.hard_expires_at THEN
        RAISE EXCEPTION 'network policy approval payload and origin are immutable';
    END IF;

    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER network_policy_approvals_no_update
    BEFORE UPDATE ON network_policy_approvals
    FOR EACH ROW EXECUTE FUNCTION network_policy_approvals_guard_update();

-- Sweep selection, occupancy count and binding-specific revocation.
CREATE INDEX IF NOT EXISTS idx_network_policy_approvals_expiry
    ON network_policy_approvals (household_id, hard_expires_at);
CREATE INDEX IF NOT EXISTS idx_network_policy_approvals_binding
    ON network_policy_approvals (household_id, binding_id) WHERE revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_network_policy_approvals_actor
    ON network_policy_approvals (household_id, actor_dashboard_user_id) WHERE revoked_at IS NULL;

COMMENT ON TABLE network_policy_approvals IS
    'Durable, bounded ledger of approved exception grants. Stored ids are immutable references, not verified identity or enforcement claims.';
COMMENT ON COLUMN network_policy_approvals.payload IS
    'Canonical bytes of the approved Exception. Immutable; digest is payload_sha256.';
COMMENT ON COLUMN network_policy_approvals.payload_sha256 IS
    'SHA-256 content digest of the stored bytes. Not a signature or verification claim.';
COMMENT ON COLUMN network_policy_approvals.hard_expires_at IS
    'Latest time the grant may be considered; sweep removes rows at or before this instant.';
COMMENT ON COLUMN network_policy_approvals.revoked_at IS
    'First and only revocation time; null until revoked, never cleared afterwards.';
