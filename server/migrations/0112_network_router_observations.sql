-- Latest bounded observations only. Credentials/raw controller documents excluded.
CREATE TABLE network_router_observations (
 household_id UUID NOT NULL, connection_id UUID NOT NULL, site_id TEXT NOT NULL CHECK(octet_length(site_id) BETWEEN 1 AND 128),
 connection_revision BIGINT NOT NULL, observed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
 snapshot JSONB NOT NULL CHECK(jsonb_typeof(snapshot)='object' AND octet_length(snapshot::text)<=1048576),
 PRIMARY KEY(household_id,connection_id,site_id),
 FOREIGN KEY(household_id,connection_id) REFERENCES network_controller_connections(household_id,id) ON DELETE CASCADE
);
