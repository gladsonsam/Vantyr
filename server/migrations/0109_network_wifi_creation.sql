-- Additive per-plan resource receipts. Reuse the existing operation lease;
-- never store raw controller responses or a plaintext generated Wi-Fi key.
ALTER TABLE network_controller_plans
    ADD CONSTRAINT network_controller_plans_creation_scope UNIQUE (household_id, connection_id, id);
ALTER TABLE network_controller_operations
    ADD CONSTRAINT network_controller_operations_creation_scope UNIQUE (household_id, connection_id, plan_id, id);

CREATE TABLE network_controller_creations (
    household_id UUID NOT NULL,
    connection_id UUID NOT NULL,
    plan_id UUID NOT NULL,
    operation_id UUID NULL,
    credential_key_id UUID NOT NULL,
    wifi_key_ciphertext BYTEA NOT NULL CHECK (octet_length(wifi_key_ciphertext) BETWEEN 1 AND 8192),
    owns_network BOOLEAN NOT NULL,
    stage TEXT NOT NULL CHECK (stage IN ('preview','network_creating','network_created','wifi_creating','prepared','uncertain','network_uncertain','wifi_uncertain','recovered')),
    network_id TEXT NULL CHECK (network_id ~ '^[A-Za-z0-9_-]{1,128}$'),
    network_fingerprint TEXT NULL CHECK (network_fingerprint ~ '^[0-9a-f]{64}$'),
    wifi_id TEXT NULL CHECK (wifi_id ~ '^[A-Za-z0-9_-]{1,128}$'),
    wifi_fingerprint TEXT NULL CHECK (wifi_fingerprint ~ '^[0-9a-f]{64}$'),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (household_id, connection_id, plan_id),
    FOREIGN KEY (household_id, connection_id, plan_id)
        REFERENCES network_controller_plans(household_id, connection_id, id) ON DELETE CASCADE,
    FOREIGN KEY (household_id, connection_id, plan_id, operation_id)
        REFERENCES network_controller_operations(household_id, connection_id, plan_id, id),
    CHECK (network_fingerprint IS NULL OR (owns_network AND network_id IS NOT NULL)),
    CHECK (wifi_fingerprint IS NULL OR wifi_id IS NOT NULL),
    CHECK (stage <> 'network_created' OR (owns_network AND network_id IS NOT NULL AND network_fingerprint IS NOT NULL)),
    CHECK (stage <> 'prepared' OR (network_id IS NOT NULL AND wifi_id IS NOT NULL AND wifi_fingerprint IS NOT NULL
        AND (NOT owns_network OR network_fingerprint IS NOT NULL)))
);
COMMENT ON COLUMN network_controller_creations.wifi_key_ciphertext IS
    'Purpose-separated AEAD generated Wi-Fi key; never identity-provider or router credentials.';
COMMENT ON TABLE network_controller_creations IS
    'One bounded receipt per retained controller plan. Intent precedes wire I/O; IDs precede subsequent I/O. Uncertain stages never auto-retry.';
