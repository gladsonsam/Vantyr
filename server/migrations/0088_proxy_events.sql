-- Privacy-minimal proxy observations. Identity fields are immutable worker
-- assertions, not independently verified human activity or complete history.
-- No existing credential receives a new command; opt-in issuance is required.
ALTER TABLE network_gateway_credentials
    DROP CONSTRAINT IF EXISTS network_gateway_commands_bounded;
ALTER TABLE network_gateway_credentials
    ADD CONSTRAINT network_gateway_commands_bounded CHECK (
        cardinality(allowed_commands) BETWEEN 1 AND 8
        AND allowed_commands <@ ARRAY[
            'heartbeat', 'read_policy', 'read_dns_management',
            'report_dns_status', 'report_dns_events', 'introspect_proxy',
            'report_proxy_events'
        ]::text[]
    );

CREATE TABLE network_proxy_events (
    id BIGSERIAL PRIMARY KEY,
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    -- Deliberately no device/person/gateway FK that could erase or rewrite a
    -- historical assertion on deletion. Scope is checked at authenticated ingest.
    gateway_id UUID NOT NULL,
    event_id UUID NOT NULL,
    device_id UUID NOT NULL,
    reported_person_id UUID NULL,
    worker_instance_id UUID NOT NULL,
    observed_at TIMESTAMPTZ NOT NULL,
    received_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    payload JSONB NOT NULL CHECK (octet_length(payload::text) <= 8192),
    payload_sha256 TEXT NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    UNIQUE (household_id, gateway_id, event_id),
    CHECK (expires_at > observed_at)
);
CREATE INDEX network_proxy_events_household_cursor
    ON network_proxy_events (household_id, id DESC);
CREATE INDEX network_proxy_events_device_time
    ON network_proxy_events (household_id, device_id, observed_at DESC);
CREATE INDEX network_proxy_events_person_time
    ON network_proxy_events (household_id, reported_person_id, observed_at DESC);
CREATE INDEX network_proxy_events_expiry ON network_proxy_events (expires_at);

CREATE TABLE network_proxy_event_batches (
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    gateway_id UUID NOT NULL,
    batch_id UUID NOT NULL,
    body_sha256 TEXT NOT NULL CHECK (body_sha256 ~ '^[0-9a-f]{64}$'),
    event_count INTEGER NOT NULL CHECK (event_count BETWEEN 1 AND 16),
    inserted_count INTEGER NOT NULL CHECK (inserted_count BETWEEN 0 AND event_count),
    received_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (household_id, gateway_id, batch_id)
);
CREATE INDEX network_proxy_event_batches_time
    ON network_proxy_event_batches (household_id, received_at DESC);
COMMENT ON TABLE network_proxy_events IS
    'Incomplete worker observations. Reported identity is not server-verified; no bodies, headers, query strings or opaque tunnel page paths.';
