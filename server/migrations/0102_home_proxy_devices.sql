-- Persistent, explicitly parent-authorized device protection. This is not an
-- OIDC sign-in or a claim about the person currently using the device.
-- One current credential per home/device; rotation replaces its ID and secret.
CREATE TABLE network_home_proxy_devices (
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    device_id UUID NOT NULL,
    credential_id UUID NOT NULL UNIQUE,
    generation BIGINT NOT NULL CHECK (generation > 0),
    secret_hash TEXT NOT NULL CHECK (secret_hash ~ '^[0-9a-f]{64}$'),
    issued_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ NULL,
    last_renewed_at TIMESTAMPTZ NULL,
    authorized_by UUID NULL REFERENCES dashboard_users(id) ON DELETE SET NULL,
    PRIMARY KEY(household_id,device_id),
    FOREIGN KEY(device_id,household_id) REFERENCES network_devices(id,household_id) ON DELETE CASCADE,
    CHECK(expires_at > issued_at AND expires_at <= GREATEST(issued_at,COALESCE(last_renewed_at,issued_at)) + INTERVAL '720 hours'),
    CHECK(last_renewed_at IS NULL OR last_renewed_at >= issued_at)
);
COMMENT ON TABLE network_home_proxy_devices IS
'Parent-approved persistent device capability. No person identity, gateway authority, installed trust or traffic coverage is implied. Removal or rotation invalidates the prior credential at the next bounded authority refresh.';
