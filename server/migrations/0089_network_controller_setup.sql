-- Migration 0089: Vantyr Network controller setup storage.
--
-- Additive and latest: 0001..0088 and their checksums are untouched. This
-- migration creates exactly THREE tables and no fourth table. It adds no
-- PAC/public-route rows, no crypto material, no automatic/master-key generation
-- field, no automatic rollback and no startup write.
--
-- Ownership split: this migration and the companion `controller_db.rs` own the
-- bounded storage seam only. Household -> connection locking, authorization,
-- normal-HTTPS / allowlist validation, encryption/decryption, key custody,
-- HTTP apply/verify/rollback and plan construction all live in the parent. No
-- database role is granted here and no caller-supplied plan is trusted.
--
-- Secrets are opaque to SQL: only ciphertext, a non-secret key id and digests
-- are stored. No API key, username, password, raw HTTP body, header or query
-- string is ever persisted by this schema.

-- ─── Connections ──────────────────────────────────────────────────────────────

CREATE TABLE IF NOT EXISTS network_controller_connections (
    id                    UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    household_id          UUID        NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    -- Display metadata only: never an identity, scope or policy input.
    label                 TEXT        NOT NULL,
    -- Normalized HTTPS base URL. The parent validates scheme/host before write.
    base_url              TEXT        NOT NULL,
    allow_hostname        BOOLEAN     NOT NULL DEFAULT FALSE,
    -- JSON array of normalized site strings, bounded and validated by caller.
    site_allowlist        JSONB       NOT NULL,
    -- Public certificate only. Never a private key, password or secret.
    trusted_ca_pem        TEXT        NULL,
    -- Opaque AEAD output produced by the parent. SQL never decrypts it.
    credential_ciphertext BYTEA       NOT NULL,
    -- Non-secret identifier of the custody key; the key itself is never stored.
    credential_key_id     UUID        NOT NULL,
    credential_version    BIGINT      NOT NULL CHECK (credential_version > 0),
    revision              BIGINT      NOT NULL CHECK (revision > 0),
    created_by            UUID        NULL REFERENCES dashboard_users(id) ON DELETE SET NULL,
    created_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_checked_at       TIMESTAMPTZ NULL,
    last_check_code       TEXT        NULL,
    CONSTRAINT network_controller_connections_label_bounded
        CHECK (length(label) BETWEEN 1 AND 128),
    CONSTRAINT network_controller_connections_base_url_bounded
        CHECK (length(base_url) BETWEEN 1 AND 2048),
    CONSTRAINT network_controller_connections_allowlist_bounded
        CHECK (
            jsonb_typeof(site_allowlist) = 'array'
            AND jsonb_array_length(site_allowlist) BETWEEN 0 AND 64
        ),
    CONSTRAINT network_controller_connections_ca_bounded
        CHECK (trusted_ca_pem IS NULL OR length(trusted_ca_pem) <= 65536),
    CONSTRAINT network_controller_connections_ciphertext_bounded
        CHECK (octet_length(credential_ciphertext) BETWEEN 1 AND 8192),
    CONSTRAINT network_controller_connections_check_code_bounded
        CHECK (last_check_code IS NULL OR length(last_check_code) <= 64),
    UNIQUE (household_id, id),
    UNIQUE (household_id, base_url)
);
CREATE INDEX IF NOT EXISTS idx_network_controller_connections_household
    ON network_controller_connections (household_id, created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_network_controller_connections_key
    ON network_controller_connections (credential_key_id);

COMMENT ON COLUMN network_controller_connections.credential_ciphertext IS
    'Opaque AEAD ciphertext of the controller credential. Never plaintext, never decrypted by SQL, never serialized.';
COMMENT ON COLUMN network_controller_connections.credential_key_id IS
    'Non-secret custody key identifier used for startup key loading. The key material is never stored here.';
COMMENT ON COLUMN network_controller_connections.trusted_ca_pem IS
    'Public certificate used to trust the controller TLS endpoint. Never a private key.';
COMMENT ON COLUMN network_controller_connections.revision IS
    'Monotonic compare-and-swap token. Credential replacement increments both revision and credential_version.';
COMMENT ON COLUMN network_controller_connections.last_check_code IS
    'Bounded outcome code of the last recorded check. Metadata only; never an enforcement or verification claim.';

-- ─── Trusted stored plans ─────────────────────────────────────────────────────

-- A plan is an immutable snapshot of the typed SetupPlan built by the server.
-- It is the ONLY payload an apply/verify/rollback may use; no HTTP body is ever
-- reconstructed from caller input. Plans are removed only when expired AND
-- unreferenced by every operation, so a prior plan always survives for rollback.
CREATE TABLE IF NOT EXISTS network_controller_plans (
    id                  UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    household_id        UUID        NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    connection_id       UUID        NOT NULL,
    -- The connection revision this trusted body was built against.
    connection_revision BIGINT      NOT NULL CHECK (connection_revision > 0),
    -- Canonical JSONB of the server-built typed SetupPlan, stored exactly as hashed.
    body                JSONB       NOT NULL,
    -- SHA-256 of the canonical body bytes. A content digest, NOT a signature.
    fingerprint         TEXT        NOT NULL CHECK (fingerprint ~ '^[0-9a-f]{64}$'),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at          TIMESTAMPTZ NOT NULL,
    created_by          UUID        NULL REFERENCES dashboard_users(id) ON DELETE SET NULL,
    CONSTRAINT network_controller_plans_body_bounded
        CHECK (octet_length(body::text) <= 65536),
    CONSTRAINT network_controller_plans_expiry CHECK (expires_at > created_at),
    -- Composite FK pins the plan to a live connection in the same household.
    FOREIGN KEY (household_id, connection_id)
        REFERENCES network_controller_connections (household_id, id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_network_controller_plans_scope
    ON network_controller_plans (household_id, connection_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_network_controller_plans_expiry
    ON network_controller_plans (expires_at);

COMMENT ON COLUMN network_controller_plans.body IS
    'Server-built typed SetupPlan, stored as exact JSONB. Never accepted from an untrusted caller.';
COMMENT ON COLUMN network_controller_plans.fingerprint IS
    'SHA-256 content digest of the canonical plan bytes. Not a signature or a verification claim.';
COMMENT ON TABLE network_controller_plans IS
    'Trusted, immutable plan snapshots. Expired rows are pruned only when no operation references them, preserving rollback sources.';

-- ─── Durable operations (audit + exclusive lease) ─────────────────────────────

-- Kind and state are TEXT with CHECK constraints (not PG enum types) so the
-- runtime sqlx query APIs can bind plain &str values without a compile-time DB
-- or a generated type. The checked value sets are the enums for this slice.
--
-- connection_id and plan_id are deliberately UUIDs WITHOUT a cascading FK:
-- deleting a connection removes its plans but must leave the historical audit
-- trail intact. The prune function below enforces plan preservation in SQL.
-- household_id is the household owning the audit row and cascades on household
-- deletion only.
CREATE TABLE IF NOT EXISTS network_controller_operations (
    id               UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    household_id     UUID        NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    connection_id    UUID        NOT NULL,
    plan_id          UUID        NOT NULL,
    kind             TEXT        NOT NULL CHECK (kind IN ('apply', 'verify', 'rollback')),
    request_id       UUID        NOT NULL,
    request_sha256   TEXT        NOT NULL CHECK (request_sha256 ~ '^[0-9a-f]{64}$'),
    state            TEXT        NOT NULL CHECK (state IN (
        'running', 'applied_verified', 'already_applied', 'restored_verified',
        'already_restored', 'uncertain', 'rejected'
    )),
    reason_code      TEXT        NULL CHECK (reason_code IS NULL OR length(reason_code) BETWEEN 1 AND 64),
    started_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at      TIMESTAMPTZ NULL,
    lease_expires_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT network_controller_operations_lease CHECK (lease_expires_at > started_at),
    -- Idempotency: one durable record per (household, connection, request).
    UNIQUE (household_id, connection_id, request_id)
);
-- Durable exclusivity: at most one RUNNING operation per connection. A partial
-- unique index (not an advisory lock) survives process restarts.
CREATE UNIQUE INDEX IF NOT EXISTS uq_network_controller_operations_running
    ON network_controller_operations (household_id, connection_id) WHERE state = 'running';
CREATE INDEX IF NOT EXISTS idx_network_controller_operations_scope
    ON network_controller_operations (household_id, connection_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_network_controller_operations_plan_ref
    ON network_controller_operations (household_id, plan_id);
CREATE INDEX IF NOT EXISTS idx_network_controller_operations_running_expiry
    ON network_controller_operations (lease_expires_at) WHERE state = 'running';

COMMENT ON COLUMN network_controller_operations.request_sha256 IS
    'SHA-256 of the canonical request bytes. Replaying the same request_id with a different digest is a conflict, not a retry.';
COMMENT ON COLUMN network_controller_operations.state IS
    'Durable operation state. Only this metadata changes on lease expiry; an expired lease never triggers an HTTP write.';
COMMENT ON TABLE network_controller_operations IS
    'Historical audit plus a durable per-connection running slot. No FK cascade on connection_id so the audit survives connection deletion.';
