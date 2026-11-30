-- Separate session credentials from Integration API keys. Both remain sealed
-- with the existing purpose/household/connection/version AEAD binding.
ALTER TABLE network_controller_connections
    ADD COLUMN auth_kind TEXT NOT NULL DEFAULT 'api_key'
        CHECK (auth_kind IN ('api_key','session')),
    ADD COLUMN connect_ip TEXT NULL
        CHECK (connect_ip IS NULL OR
            (length(connect_ip) BETWEEN 2 AND 45 AND connect_ip=host(connect_ip::inet))),
    ADD CONSTRAINT network_controller_named_address
        CHECK (connect_ip IS NULL OR allow_hostname);

-- Two appliances may present the same TLS name, while being explicitly pinned
-- to different addresses. Never resolve that name through an unrelated DNS path.
ALTER TABLE network_controller_connections
    DROP CONSTRAINT network_controller_connections_household_id_base_url_key;
CREATE UNIQUE INDEX network_controller_endpoint_unique
    ON network_controller_connections(household_id,base_url,COALESCE(connect_ip,''));
