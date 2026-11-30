-- Short-lived guest entry context. Redirect metadata is a hint, never a grant.
-- OIDC still verifies the identity and a parent must assign the exact device.
CREATE TABLE network_family_guest_entries (
    browser_hash TEXT PRIMARY KEY CHECK (browser_hash ~ '^[0-9a-f]{64}$'),
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    connection_id UUID NOT NULL,
    connection_revision BIGINT NOT NULL CHECK (connection_revision > 0),
    scope_revision BIGINT NOT NULL CHECK (scope_revision > 0),
    site_id TEXT NOT NULL CHECK (octet_length(site_id) BETWEEN 1 AND 128),
    network_id TEXT NOT NULL CHECK (octet_length(network_id) BETWEEN 1 AND 128),
    wifi_id TEXT NOT NULL CHECK (octet_length(wifi_id) BETWEEN 1 AND 128),
    client_mac TEXT NOT NULL CHECK (client_mac ~ '^([0-9a-f]{2}:){5}[0-9a-f]{2}$'),
    association_hash TEXT NOT NULL CHECK (association_hash ~ '^[0-9a-f]{64}$'),
    family_session_hash TEXT NULL REFERENCES network_family_sessions(token_hash) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    expires_at TIMESTAMPTZ NOT NULL CHECK (expires_at > created_at),
    FOREIGN KEY (household_id,connection_id)
        REFERENCES network_controller_connections(household_id,id) ON DELETE CASCADE
);
CREATE INDEX network_family_guest_entries_home
    ON network_family_guest_entries(household_id,expires_at);
