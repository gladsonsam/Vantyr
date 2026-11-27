-- SOURCE DRAFT: no runtime endpoints or authorization services are wired.
-- Explicit new scopes only; this does not grant them to any credential.
-- Existing migration bytes and existing credential arrays are untouched.
ALTER TABLE network_gateway_credentials
    DROP CONSTRAINT IF EXISTS network_gateway_commands_bounded;
ALTER TABLE network_gateway_credentials
    ADD CONSTRAINT network_gateway_commands_bounded CHECK (
        cardinality(allowed_commands) BETWEEN 1 AND 8
        AND allowed_commands <@ ARRAY[
            'heartbeat', 'read_policy', 'read_dns_management',
            'report_dns_status', 'report_dns_events', 'introspect_proxy',
            'report_proxy_events', 'read_proxy_runtime', 'report_proxy_runtime'
        ]::text[]
    );

-- One deployment-owned Primary slot. No URL, bind address, port, path, token,
-- public certificate or private key is stored in desired control state.
-- Initial absence is unconfigured: a future service may create only a disabled
-- revision-1 row, never infer an enabled assignment from inventory or a report.
CREATE TABLE network_proxy_runtime_desired (
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    gateway_id UUID NOT NULL CHECK (gateway_id <> '00000000-0000-0000-0000-000000000000'),
    kind TEXT NOT NULL DEFAULT 'proxy' CHECK (kind = 'proxy'),
    slot TEXT NOT NULL DEFAULT 'primary' CHECK (slot = 'primary'),
    revision BIGINT NOT NULL CHECK (revision > 0),
    generation UUID NOT NULL CHECK (generation <> '00000000-0000-0000-0000-000000000000'),
    enabled BOOLEAN NOT NULL,
    policy_revision BIGINT CHECK (policy_revision > 0),
    policy_sha256 TEXT CHECK (policy_sha256 ~ '^[0-9a-f]{64}$'),
    inspection_mode TEXT NOT NULL CHECK (inspection_mode IN ('off', 'managed')),
    inspection_device_ids JSONB NOT NULL DEFAULT '[]'::jsonb,
    expected_ca_sha256 TEXT CHECK (expected_ca_sha256 ~ '^[0-9a-f]{64}$'),
    desired_sha256 TEXT NOT NULL CHECK (desired_sha256 ~ '^[0-9a-f]{64}$'),
    updated_at TIMESTAMPTZ NOT NULL,
    valid_until TIMESTAMPTZ NOT NULL CHECK (valid_until > updated_at),
    updated_by UUID REFERENCES dashboard_users(id) ON DELETE SET NULL,
    PRIMARY KEY (household_id, gateway_id),
    FOREIGN KEY (gateway_id, household_id, kind)
        REFERENCES network_gateways(id, household_id, kind) ON DELETE CASCADE,
    FOREIGN KEY (household_id, policy_revision)
        REFERENCES network_policies(household_id, revision) ON DELETE RESTRICT,
    CHECK (jsonb_typeof(inspection_device_ids) = 'array'),
    CHECK (jsonb_array_length(inspection_device_ids) <= 256),
    CHECK (octet_length(inspection_device_ids::text) <= 12288),
    CHECK (
        (enabled AND policy_revision IS NOT NULL AND policy_sha256 IS NOT NULL)
        OR (NOT enabled AND policy_revision IS NULL AND policy_sha256 IS NULL
            AND inspection_mode = 'off')
    ),
    CHECK (
        (inspection_mode = 'off' AND inspection_device_ids = '[]'::jsonb
            AND expected_ca_sha256 IS NULL)
        OR (inspection_mode = 'managed' AND enabled
            AND jsonb_array_length(inspection_device_ids) BETWEEN 1 AND 256
            AND expected_ca_sha256 IS NOT NULL)
    )
);

-- Future service MUST validate typed UUID uniqueness/non-nil/inventory and
-- policy revision+digest+live authority through the existing policy service.
-- The FK only prevents pruning a referenced policy; it is not approval proof.
-- CAS: under household/gateway lock, expected_revision must equal current;
-- canonical-body no-op retains revision+generation, changed body increments
-- positive BIGINT revision and mints a non-nil UUID generation. No auto-repin.
COMMENT ON TABLE network_proxy_runtime_desired IS
    'Proposed deployment-owned runtime state. Saved desired is not applied, running, trust-installed or coverage evidence.';

-- One current epoch row per gateway, bound to one exact current credential and
-- worker instance. Epoch is public correlation, never bearer authority.
CREATE TABLE network_proxy_runtime_epochs (
    household_id UUID NOT NULL,
    gateway_id UUID NOT NULL,
    credential_id UUID NOT NULL,
    worker_instance_id UUID NOT NULL CHECK (worker_instance_id <> '00000000-0000-0000-0000-000000000000'),
    desired_generation UUID NOT NULL CHECK (desired_generation <> '00000000-0000-0000-0000-000000000000'),
    report_epoch UUID NOT NULL CHECK (report_epoch <> '00000000-0000-0000-0000-000000000000'),
    -- Start of current lease grant/renewal, NOT epoch birth or report receipt.
    issued_at TIMESTAMPTZ NOT NULL,
    lease_expires_at TIMESTAMPTZ NOT NULL,
    highest_sequence BIGINT CHECK (highest_sequence > 0),
    last_report_id UUID CHECK (last_report_id <> '00000000-0000-0000-0000-000000000000'),
    last_received_at TIMESTAMPTZ,
    last_effective_expires_at TIMESTAMPTZ,
    PRIMARY KEY (household_id, gateway_id),
    UNIQUE (household_id, gateway_id, report_epoch),
    FOREIGN KEY (household_id, gateway_id)
        REFERENCES network_proxy_runtime_desired(household_id, gateway_id) ON DELETE CASCADE,
    FOREIGN KEY (credential_id, household_id, gateway_id)
        REFERENCES network_gateway_credentials(id, household_id, gateway_id) ON DELETE CASCADE,
    CHECK (lease_expires_at > issued_at),
    -- Proposed maximum ceiling only; operational durations need capacity review.
    CHECK (lease_expires_at <= issued_at + INTERVAL '30 seconds'),
    CHECK (
        (highest_sequence IS NULL AND last_report_id IS NULL
            AND last_received_at IS NULL AND last_effective_expires_at IS NULL)
        OR (highest_sequence IS NOT NULL AND last_report_id IS NOT NULL
            AND last_received_at IS NOT NULL
            AND last_effective_expires_at IS NOT NULL
            AND last_effective_expires_at > last_received_at)
    )
);

-- Mandatory transactional rule, NOT implemented by this DDL:
-- lock epoch; derive fresh clock_timestamp AFTER lock waits; live different
-- instance + same current credential => 409 contention, no mutation. Never
-- implement read as an unconditional ON CONFLICT UPDATE takeover. Replacement
-- requires expiry, authenticated credential rotation or explicit admin CAS
-- recovery. Expired same-instance renewal mints a NEW epoch. Live renewal must
-- update only issued_at/lease_expires_at from a fresh DB clock, NOT
-- highest_sequence, last_received_at or report freshness. Each grant remains
-- bounded by issued_at+30s and current desired/credential/authority expiry.
-- Replacement clears all last-report fields; it does not resurrect history.

CREATE TABLE network_proxy_runtime_receipts (
    household_id UUID NOT NULL,
    gateway_id UUID NOT NULL,
    request_kind TEXT NOT NULL CHECK (request_kind IN ('desired', 'report', 'epoch_recovery')),
    request_id UUID NOT NULL CHECK (request_id <> '00000000-0000-0000-0000-000000000000'),
    request_sha256 TEXT NOT NULL CHECK (request_sha256 ~ '^[0-9a-f]{64}$'),
    result_revision BIGINT NOT NULL CHECK (result_revision > 0),
    result_generation UUID NOT NULL CHECK (result_generation <> '00000000-0000-0000-0000-000000000000'),
    report_epoch UUID CHECK (report_epoch <> '00000000-0000-0000-0000-000000000000'),
    sequence BIGINT CHECK (sequence > 0),
    -- Closed typed response only; no request secrets or arbitrary error text.
    response_body BYTEA NOT NULL CHECK (octet_length(response_body) BETWEEN 1 AND 16384),
    received_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL CHECK (expires_at > received_at),
    PRIMARY KEY (household_id, gateway_id, request_kind, request_id),
    FOREIGN KEY (household_id, gateway_id)
        REFERENCES network_proxy_runtime_desired(household_id, gateway_id) ON DELETE CASCADE,
    CHECK (
        (request_kind = 'report' AND report_epoch IS NOT NULL AND sequence IS NOT NULL)
        OR (request_kind <> 'report' AND report_epoch IS NULL AND sequence IS NULL)
    ),
    CHECK (expires_at <= received_at + INTERVAL '30 days')
);
CREATE UNIQUE INDEX network_proxy_runtime_receipt_sequence
    ON network_proxy_runtime_receipts (household_id, gateway_id, report_epoch, sequence)
    WHERE request_kind = 'report';
CREATE INDEX network_proxy_runtime_receipt_expiry
    ON network_proxy_runtime_receipts (expires_at, household_id, gateway_id);

-- Immutable historical WORKER ASSERTIONS; no live gateway/credential FK which
-- could reattribute or delete a report when that identity is removed. Household
-- deletion still removes household-owned data. There is deliberately no verified,
-- trust_installed, coverage_complete or independently_stopped boolean.
CREATE TABLE network_proxy_runtime_history (
    id BIGSERIAL PRIMARY KEY,
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    gateway_id UUID NOT NULL CHECK (gateway_id <> '00000000-0000-0000-0000-000000000000'),
    credential_id UUID NOT NULL CHECK (credential_id <> '00000000-0000-0000-0000-000000000000'),
    worker_instance_id UUID NOT NULL CHECK (worker_instance_id <> '00000000-0000-0000-0000-000000000000'),
    report_epoch UUID NOT NULL CHECK (report_epoch <> '00000000-0000-0000-0000-000000000000'),
    report_id UUID NOT NULL CHECK (report_id <> '00000000-0000-0000-0000-000000000000'),
    desired_generation UUID NOT NULL CHECK (desired_generation <> '00000000-0000-0000-0000-000000000000'),
    desired_revision BIGINT NOT NULL CHECK (desired_revision > 0),
    sequence BIGINT NOT NULL CHECK (sequence > 0),
    state TEXT NOT NULL CHECK (state IN ('disabled', 'stopping', 'starting', 'active', 'failed', 'closed_stale')),
    payload BYTEA NOT NULL CHECK (octet_length(payload) BETWEEN 1 AND 8192),
    payload_sha256 TEXT NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    observed_at TIMESTAMPTZ NOT NULL,
    received_at TIMESTAMPTZ NOT NULL,
    effective_expires_at TIMESTAMPTZ NOT NULL CHECK (effective_expires_at > received_at),
    retain_until TIMESTAMPTZ NOT NULL CHECK (retain_until > received_at),
    provenance TEXT NOT NULL DEFAULT 'worker_reported' CHECK (provenance = 'worker_reported'),
    UNIQUE (household_id, gateway_id, report_id),
    UNIQUE (household_id, gateway_id, report_epoch, sequence),
    CHECK (effective_expires_at <= received_at + INTERVAL '30 seconds'),
    CHECK (retain_until <= received_at + INTERVAL '30 days')
);
CREATE INDEX network_proxy_runtime_history_cursor
    ON network_proxy_runtime_history (household_id, gateway_id, id DESC);
CREATE INDEX network_proxy_runtime_history_expiry
    ON network_proxy_runtime_history (retain_until, id);

-- REQUIRED before endpoint wiring: service inserts under the household/gateway
-- lock, prunes expired and excess receipts/history with bounded batches and
-- enforces <=100 retained rows of each per gateway plus existing gateway/HID
-- caps. These count caps are NOT enforced by per-row CHECK constraints. Idle
-- sweeps must be owned and bounded too. Replay protection is retention-bounded.
-- Exact report replay returns ORIGINAL received_at/effective expiry and does
-- not refresh status. last_received_at comes from fresh DB clock_timestamp,
-- never worker observed_at; read-renewal cannot extend a report's green window.
-- Disabled+Stopped+Off consistency is merely an authenticated worker assertion.
COMMENT ON TABLE network_proxy_runtime_history IS
    'Incomplete immutable worker assertions; no stop/join, client trust or coverage proof. Freshness uses database receipt time only.';

CREATE FUNCTION network_proxy_runtime_assertions_no_update() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'proxy runtime receipts and assertions are immutable';
END;
$$;
CREATE TRIGGER network_proxy_runtime_history_no_update
    BEFORE UPDATE ON network_proxy_runtime_history
    FOR EACH ROW EXECUTE FUNCTION network_proxy_runtime_assertions_no_update();
CREATE TRIGGER network_proxy_runtime_receipts_no_update
    BEFORE UPDATE ON network_proxy_runtime_receipts
    FOR EACH ROW EXECUTE FUNCTION network_proxy_runtime_assertions_no_update();
