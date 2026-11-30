-- Migration 0097: bounded source foundation for DNS endpoint reporting,
-- advertised admin intent and controlled-query verification.
--
-- Additive, source-only. No routes, no OS/controller probe, no resolver or
-- engine, no policy/enforcement/filtering badge. A reported listener is an
-- authenticated worker observation; an advertised intent is admin metadata;
-- a completed verification witnesses only one controlled TXT exchange from an
-- authenticated caller. None of these claim installation, reachability,
-- device identity or universal traffic coverage.
--
-- Parent/closure inventory (ROOT integrates the exact hooks, see handoff):
--   * (household_id, gateway_id) -> network_gateways(id, household_id) CASCADE
--   * (credential_id, household_id, gateway_id)
--       -> network_gateway_credentials(id, household_id, gateway_id) CASCADE
--   * dashboard_session_id BIGINT -> dashboard_sessions(id) ON DELETE CASCADE
--     with a LEADING dashboard_session_id index on both verification tables.
--   * No actor/user/device/person FK, no policy FK/prune pin, no source-IP.
--   * origin_session_id is an opaque UUID proven live only through the exact
--     maintained policy_approval_authority on every issue/complete.
-- Counts (5 endpoints, 8 challenges, one report/intent/latest verification per
-- household+gateway) are enforced transactionally by the owning service under
-- the household lock; expiry rows are swept/deleted inside that transaction.

-- Latest authenticated worker endpoint report, one row per household+gateway.
-- The credential is the exact worker credential that delivered this report;
-- receipt expiry is capped by the authenticated credential expiry in service.
CREATE TABLE IF NOT EXISTS network_dns_endpoint_reports (
    household_id       UUID        NOT NULL,
    gateway_id         UUID        NOT NULL,
    credential_id      UUID        NOT NULL,
    report_id          UUID        NOT NULL,
    boot_id            UUID        NOT NULL,
    observed_at        TIMESTAMPTZ NOT NULL,
    received_at        TIMESTAMPTZ NOT NULL,
    expires_at         TIMESTAMPTZ NOT NULL,
    policy_revision    BIGINT      NOT NULL CHECK (policy_revision > 0),
    policy_published_at TIMESTAMPTZ NOT NULL,
    policy_sha256      TEXT        NOT NULL CHECK (policy_sha256 ~ '^[0-9a-f]{64}$'),
    identity_sha256    TEXT        NOT NULL CHECK (identity_sha256 ~ '^[0-9a-f]{64}$'),
    endpoints          JSONB       NOT NULL,
    PRIMARY KEY (household_id, gateway_id),
    CONSTRAINT network_dns_endpoint_reports_credential_scope
        FOREIGN KEY (credential_id, household_id, gateway_id)
        REFERENCES network_gateway_credentials(id, household_id, gateway_id) ON DELETE CASCADE,
    CONSTRAINT network_dns_endpoint_reports_gateway_scope
        FOREIGN KEY (gateway_id, household_id)
        REFERENCES network_gateways(id, household_id) ON DELETE CASCADE,
    CONSTRAINT network_dns_endpoint_reports_payload_bounded
        CHECK (octet_length(endpoints::text) BETWEEN 0 AND 16384),
    CONSTRAINT network_dns_endpoint_reports_window_bounded
        CHECK (expires_at > received_at
               AND expires_at <= received_at + interval '120 seconds')
);
CREATE INDEX IF NOT EXISTS idx_dns_endpoint_reports_expiry
    ON network_dns_endpoint_reports (household_id, gateway_id, expires_at);

COMMENT ON TABLE network_dns_endpoint_reports IS
    'Latest authenticated worker listener report. Observation only: no bind, reachability, enforcement or installation claim.';
COMMENT ON COLUMN network_dns_endpoint_reports.credential_id IS
    'Exact worker credential that delivered the report; receipt expiry is capped by its expiry.';
COMMENT ON COLUMN network_dns_endpoint_reports.policy_sha256 IS
    'SHA-256 of canonical bytes of the full assigned policy, recomputed server-side. Not a signature.';
COMMENT ON COLUMN network_dns_endpoint_reports.identity_sha256 IS
    'Canonical boot/policy/endpoints identity digest; a match retains report_id across renewals, a changed identity deletes prior challenges.';

-- Admin-saved advertised intent. Separate from the report and never a bind,
-- report, probe target or reachability claim. No actor archive: the version
-- CAS is the only mutation guard and no principal is persisted here.
CREATE TABLE IF NOT EXISTS network_dns_endpoint_intents (
    household_id UUID        NOT NULL,
    gateway_id   UUID        NOT NULL,
    version      BIGINT      NOT NULL CHECK (version > 0),
    transport    TEXT        NOT NULL CHECK (transport IN ('udp','tcp','dot','doh','doq')),
    target       TEXT        NOT NULL,
    note         TEXT        NULL,
    updated_at   TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (household_id, gateway_id),
    CONSTRAINT network_dns_endpoint_intents_gateway_scope
        FOREIGN KEY (gateway_id, household_id)
        REFERENCES network_gateways(id, household_id) ON DELETE CASCADE,
    CONSTRAINT network_dns_endpoint_intents_target_bounded
        CHECK (octet_length(target) BETWEEN 1 AND 253 AND target = btrim(target)),
    CONSTRAINT network_dns_endpoint_intents_note_bounded
        CHECK (note IS NULL OR octet_length(note) BETWEEN 1 AND 256)
);

COMMENT ON TABLE network_dns_endpoint_intents IS
    'Admin-declared advertised target metadata. Never resolved, probed or treated as a reachable listener.';

-- Controlled-query challenges. At most 8 live rows per household+gateway;
-- dashboard_session_id is the exact originating cookie session and cascades on
-- logout/account removal. proof_hash is NULL until the single worker delivery
-- writes its digest; the raw proof is never persisted.
CREATE TABLE IF NOT EXISTS network_dns_verification_challenges (
    household_id        UUID        NOT NULL,
    gateway_id          UUID        NOT NULL,
    challenge_id        UUID        NOT NULL,
    report_id           UUID        NOT NULL,
    boot_id             UUID        NOT NULL,
    credential_id       UUID        NOT NULL,
    dashboard_session_id BIGINT     NOT NULL CHECK (dashboard_session_id > 0)
        REFERENCES dashboard_sessions(id) ON DELETE CASCADE,
    origin_session_id   UUID        NOT NULL CHECK (origin_session_id <> '00000000-0000-0000-0000-000000000000'),
    transport           TEXT        NOT NULL CHECK (transport IN ('udp','tcp','dot','doh','doq')),
    policy_revision     BIGINT      NOT NULL CHECK (policy_revision > 0),
    policy_published_at TIMESTAMPTZ NOT NULL,
    policy_sha256       TEXT        NOT NULL CHECK (policy_sha256 ~ '^[0-9a-f]{64}$'),
    qname               TEXT        NOT NULL UNIQUE
        CHECK (qname ~ '^[0-9a-f]{32}\.[0-9a-f]{32}\.vantyr-check\.invalid$'),
    proof_hash          TEXT        NULL CHECK (proof_hash IS NULL OR proof_hash ~ '^[0-9a-f]{64}$'),
    delivered_at        TIMESTAMPTZ NULL,
    created_at          TIMESTAMPTZ NOT NULL,
    expires_at          TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (household_id, gateway_id, challenge_id),
    CONSTRAINT network_dns_verification_challenges_credential_scope
        FOREIGN KEY (credential_id, household_id, gateway_id)
        REFERENCES network_gateway_credentials(id, household_id, gateway_id) ON DELETE CASCADE,
    CONSTRAINT network_dns_verification_challenges_gateway_scope
        FOREIGN KEY (gateway_id, household_id)
        REFERENCES network_gateways(id, household_id) ON DELETE CASCADE,
    CONSTRAINT network_dns_verification_challenges_delivery_pair
        CHECK ((proof_hash IS NULL) = (delivered_at IS NULL)
               AND (delivered_at IS NULL OR (delivered_at >= created_at AND delivered_at < expires_at))),
    CONSTRAINT network_dns_verification_challenges_window_bounded
        CHECK (expires_at > created_at
               AND expires_at <= created_at + interval '60 seconds')
);
-- LEADING dashboard_session_id index: account/session closure and all
-- originating-session lookups use the first column.
CREATE INDEX IF NOT EXISTS idx_dns_verification_challenges_origin
    ON network_dns_verification_challenges (dashboard_session_id);
CREATE INDEX IF NOT EXISTS idx_dns_verification_challenges_expiry
    ON network_dns_verification_challenges (household_id, gateway_id, expires_at);
CREATE INDEX IF NOT EXISTS idx_dns_verification_challenges_undelivered
    ON network_dns_verification_challenges (household_id, gateway_id, challenge_id)
    WHERE proof_hash IS NULL;

COMMENT ON TABLE network_dns_verification_challenges IS
    'Bounded controlled-query challenges. Raw proof is never stored; only its hash after the single delivery.';
COMMENT ON COLUMN network_dns_verification_challenges.proof_hash IS
    'SHA-256 of the one-time proof, written once on first worker delivery; NULL until then.';
COMMENT ON COLUMN network_dns_verification_challenges.origin_session_id IS
    'Opaque network origin id proven live on every use via the maintained authority; no persistent device/person FK.';

-- Latest bounded controlled-query verification, one row per household+gateway.
-- No qname, nonce, proof or secret answer column exists here.
CREATE TABLE IF NOT EXISTS network_dns_verifications (
    household_id        UUID        NOT NULL,
    gateway_id          UUID        NOT NULL,
    id                  UUID        NOT NULL,
    challenge_id        UUID        NOT NULL,
    report_id           UUID        NOT NULL,
    credential_id       UUID        NOT NULL,
    dashboard_session_id BIGINT     NOT NULL CHECK (dashboard_session_id > 0)
        REFERENCES dashboard_sessions(id) ON DELETE CASCADE,
    origin_session_id   UUID        NOT NULL CHECK (origin_session_id <> '00000000-0000-0000-0000-000000000000'),
    transport           TEXT        NOT NULL CHECK (transport IN ('udp','tcp','dot','doh','doq')),
    policy_revision     BIGINT      NOT NULL CHECK (policy_revision > 0),
    policy_published_at TIMESTAMPTZ NOT NULL,
    policy_sha256       TEXT        NOT NULL CHECK (policy_sha256 ~ '^[0-9a-f]{64}$'),
    completed_at        TIMESTAMPTZ NOT NULL,
    expires_at          TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (household_id, gateway_id),
    CONSTRAINT network_dns_verifications_credential_scope
        FOREIGN KEY (credential_id, household_id, gateway_id)
        REFERENCES network_gateway_credentials(id, household_id, gateway_id) ON DELETE CASCADE,
    CONSTRAINT network_dns_verifications_gateway_scope
        FOREIGN KEY (gateway_id, household_id)
        REFERENCES network_gateways(id, household_id) ON DELETE CASCADE,
    CONSTRAINT network_dns_verifications_window_bounded
        CHECK (expires_at > completed_at
               AND expires_at <= completed_at + interval '60 seconds')
);
CREATE INDEX IF NOT EXISTS idx_dns_verifications_origin
    ON network_dns_verifications (dashboard_session_id);
CREATE INDEX IF NOT EXISTS idx_dns_verifications_expiry
    ON network_dns_verifications (household_id, gateway_id, expires_at);

COMMENT ON TABLE network_dns_verifications IS
    'Latest bounded completion marker for one controlled query. Witnesses only that exchange, not device installation or traffic coverage.';

-- Only the first paired proof-hash delivery may update a challenge. Scope,
-- origin, nonce and authority windows cannot be rebound by a future caller.
CREATE OR REPLACE FUNCTION guard_dns_verification_challenge_update()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF NEW IS NOT DISTINCT FROM OLD THEN RETURN NEW; END IF;
    IF OLD.proof_hash IS NULL AND OLD.delivered_at IS NULL
       AND NEW.proof_hash IS NOT NULL AND NEW.delivered_at IS NOT NULL
       AND (to_jsonb(NEW) - 'proof_hash' - 'delivered_at') =
           (to_jsonb(OLD) - 'proof_hash' - 'delivered_at') THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'DNS verification challenge coordinates are immutable';
END;
$$;
CREATE TRIGGER dns_verification_challenge_immutable
BEFORE UPDATE ON network_dns_verification_challenges
FOR EACH ROW EXECUTE FUNCTION guard_dns_verification_challenge_update();
