-- Latest access per assigned phone/Wi-Fi, separate from configuration history.
-- Historical member/device/assignment IDs deliberately survive their deletion
-- so the owned router grant can still be withdrawn. They are not live authority.
CREATE TABLE network_family_wifi_access (
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    connection_id UUID NOT NULL,
    device_id UUID NOT NULL,
    network_id TEXT NOT NULL CHECK (octet_length(network_id) BETWEEN 1 AND 128),
    wifi_id TEXT NOT NULL CHECK (octet_length(wifi_id) BETWEEN 1 AND 128),
    review_id UUID NOT NULL UNIQUE,
    revision BIGINT NOT NULL CHECK (revision > 0),
    controller_revision BIGINT NOT NULL CHECK (controller_revision > 0),
    member_id UUID NOT NULL,
    member_revision BIGINT NOT NULL CHECK (member_revision >= 0),
    assignment_id UUID NOT NULL,
    device_label TEXT NOT NULL CHECK (octet_length(device_label) BETWEEN 1 AND 1920),
    authority_close BOOLEAN NOT NULL,
    plan JSONB NOT NULL CHECK (jsonb_typeof(plan)='object' AND octet_length(plan::text)<=32768),
    review_expires_at TIMESTAMPTZ NOT NULL,
    applied_once BOOLEAN NOT NULL DEFAULT false,
    auto_close_attempted BOOLEAN NOT NULL DEFAULT false,
    closed_at TIMESTAMPTZ NULL,
    operation_id UUID NULL,
    request_id UUID NULL,
    request_sha256 TEXT NULL CHECK (request_sha256 IS NULL OR request_sha256 ~ '^[0-9a-f]{64}$'),
    kind TEXT NULL CHECK (kind IS NULL OR kind IN ('apply','verify','rollback')),
    state TEXT NOT NULL DEFAULT 'prepared' CHECK (state IN ('prepared','running','applied_verified','already_applied','restored_verified','already_restored','uncertain','rejected')),
    lease_expires_at TIMESTAMPTZ NULL,
    reason_code TEXT NULL CHECK (reason_code IS NULL OR octet_length(reason_code)<=64),
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (household_id,connection_id,device_id,network_id,wifi_id),
    FOREIGN KEY (household_id,connection_id) REFERENCES network_controller_connections(household_id,id) ON DELETE CASCADE,
    CHECK ((state='prepared' AND operation_id IS NULL AND request_id IS NULL AND request_sha256 IS NULL AND kind IS NULL)
        OR (state<>'prepared' AND operation_id IS NOT NULL AND request_id IS NOT NULL AND request_sha256 IS NOT NULL AND kind IS NOT NULL)),
    CHECK (state<>'running' OR lease_expires_at IS NOT NULL),
    CHECK (closed_at IS NULL OR applied_once)
);
CREATE INDEX network_family_wifi_access_home ON network_family_wifi_access(household_id,updated_at DESC);
CREATE INDEX network_family_wifi_access_cleanup ON network_family_wifi_access(review_id)
    WHERE applied_once AND closed_at IS NULL AND authority_close AND NOT auto_close_attempted;
