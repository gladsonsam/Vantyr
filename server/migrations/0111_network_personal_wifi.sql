-- Public reviews stay in controller plans. Secret-bearing recovery snapshots
-- use purpose-scoped authenticated encryption, never public plan/operation JSON.
CREATE TABLE network_controller_enterprise_changes (
    household_id UUID NOT NULL,
    connection_id UUID NOT NULL,
    plan_id UUID NOT NULL,
    operation_id UUID NULL,
    scope_revision BIGINT NOT NULL CHECK (scope_revision > 0),
    service_fingerprint TEXT NOT NULL CHECK (service_fingerprint ~ '^[0-9a-f]{64}$'),
    credential_key_id UUID NOT NULL,
    backup_ciphertext BYTEA NOT NULL CHECK (octet_length(backup_ciphertext) BETWEEN 53 AND 262196),
    journal JSONB NOT NULL CHECK (jsonb_typeof(journal)='object' AND octet_length(journal::text)<=8192),
    has_effects BOOLEAN NOT NULL DEFAULT FALSE,
    recovered BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (household_id,connection_id,plan_id),
    FOREIGN KEY (household_id,connection_id,plan_id)
        REFERENCES network_controller_plans(household_id,connection_id,id) ON DELETE CASCADE,
    FOREIGN KEY (household_id,connection_id,plan_id,operation_id)
        REFERENCES network_controller_operations(household_id,connection_id,plan_id,id)
);
