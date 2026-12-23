-- A home makes hundreds of DNS lookups a minute. The old ceiling of 5,000 rows
-- held about 15 minutes of them; the server now keeps up to 1,000,000 by default.

ALTER TABLE network_dns_retention_settings
    DROP CONSTRAINT network_dns_retention_settings_max_queries_check;
ALTER TABLE network_dns_retention_settings
    ADD CONSTRAINT network_dns_retention_settings_max_queries_check
    CHECK (max_queries BETWEEN 1 AND 2000000);

-- 5,000 was the most the settings page allowed, so it meant "as much as possible".
-- Smaller values were a choice and stay.
UPDATE network_dns_retention_settings
    SET max_queries = 1000000, version = version + 1
    WHERE max_queries = 5000;

-- Substring search cannot use the name index, and nothing orders by receipt time
-- any more. At a million rows each of these costs more to write than it saves.
DROP INDEX idx_network_dns_events_household_name;
DROP INDEX idx_network_dns_events_household_reason;
DROP INDEX idx_network_dns_events_received;
DROP INDEX idx_network_dns_events_household_device;
-- Most lookups carry no device id, so only those that do are indexed.
CREATE INDEX idx_network_dns_events_device
    ON network_dns_events (device_id, observed_at DESC, id DESC) WHERE device_id IS NOT NULL;
CREATE INDEX idx_network_dns_events_household_client
    ON network_dns_events (household_id, client_addr, observed_at DESC, id DESC);

-- Counts read only the time index, which needs a recently vacuumed table.
ALTER TABLE network_dns_events SET (
    autovacuum_vacuum_insert_scale_factor = 0.02,
    autovacuum_vacuum_scale_factor = 0.02,
    autovacuum_analyze_scale_factor = 0.02
);

-- DNS replay guards are now kept for a day (see `guard_lifetime`), not 30, so they
-- are pruned per source. `dedupe_until` stays observed_at + 30 days + 60 seconds.
DROP INDEX network_alert_admissions_household_id_dedupe_until_idx;
CREATE INDEX network_alert_admissions_household_source_until
    ON network_alert_admissions (household_id, source, dedupe_until);

-- As in 0095, except that a deleted lookup older than its guard needs no new guard,
-- and the cap reads the maintained counter instead of counting every guard per row.
CREATE OR REPLACE FUNCTION network_alert_source_deleted() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE s text; g uuid; d text; k text; lifetime interval;
BEGIN
 IF TG_TABLE_NAME='network_dns_events' THEN s:='dns';g:='00000000-0000-0000-0000-000000000000';d:=NULL;k:='legacy_dns_unknown';lifetime:=interval '86460 seconds';
 ELSE s:='proxy';g:=OLD.gateway_id;d:=OLD.payload_sha256;k:='proxy_instance_v1';lifetime:=interval '2592060 seconds'; END IF;
 IF OLD.observed_at+lifetime>CURRENT_TIMESTAMP AND EXISTS(SELECT 1 FROM network_households WHERE id=OLD.household_id)
 AND NOT EXISTS(SELECT 1 FROM network_alert_admissions WHERE household_id=OLD.household_id AND source=s AND source_gateway=g AND event_id=OLD.event_id) THEN
  IF (SELECT admissions FROM network_alert_usage WHERE household_id=OLD.household_id)>=10000000 THEN RAISE EXCEPTION 'network alert replay guard cap'; END IF;
  INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind)
  VALUES(OLD.household_id,s,g,OLD.event_id,d,OLD.observed_at,OLD.observed_at+interval '2592060 seconds',k);
 END IF;
 DELETE FROM network_alert_history WHERE household_id=OLD.household_id AND source=s AND source_gateway=g AND event_id=OLD.event_id;
 RETURN OLD;
END; $$;
