-- Source intake, minimal replay guards and versioned local classification.
-- Paired with the same binary's household/user prelocks and retained-row hook.
-- No routes, destination registry or external delivery is enabled here.
ALTER TABLE network_alert_admissions ALTER COLUMN payload_sha256 DROP NOT NULL;
ALTER TABLE network_alert_admissions ADD COLUMN digest_kind text NOT NULL DEFAULT 'foundation_v0';
ALTER TABLE network_alert_admissions ADD CONSTRAINT network_alert_digest_kind CHECK (
 (digest_kind IN ('foundation_v0','dns_typed_v1','proxy_instance_v1') AND payload_sha256 IS NOT NULL) OR
 (digest_kind='legacy_dns_unknown' AND source='dns' AND payload_sha256 IS NULL));
ALTER TABLE network_alert_admissions ADD CONSTRAINT network_alert_digest_source CHECK ((digest_kind<>'dns_typed_v1' OR source='dns') AND (digest_kind<>'proxy_instance_v1' OR source='proxy'));
-- Existing DNS rows cannot recover their pre-normalization typed payload hash.
INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind)
 SELECT household_id,'dns','00000000-0000-0000-0000-000000000000',event_id,NULL,observed_at,
 observed_at+interval '2592060 seconds','legacy_dns_unknown' FROM network_dns_events
 WHERE observed_at+interval '2592060 seconds'>CURRENT_TIMESTAMP ON CONFLICT DO NOTHING;
INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind)
 SELECT household_id,'proxy',gateway_id,event_id,payload_sha256,observed_at,
 observed_at+interval '2592060 seconds','proxy_instance_v1' FROM network_proxy_events
 WHERE observed_at+interval '2592060 seconds'>CURRENT_TIMESTAMP ON CONFLICT DO NOTHING;
DO $$ BEGIN
 IF EXISTS(SELECT 1 FROM network_alert_admissions GROUP BY household_id HAVING count(*)>100000) THEN
  RAISE EXCEPTION 'network alert cutover exceeds per-household guard cap';
 END IF;
END; $$;

-- All semantic catalog writers, including direct maintained SQL, advance this
-- generation in their own transaction. BEFORE STATEMENT takes this singleton
-- before row mutations, consistently across tables; intake only READS it.
-- Catalog TRUNCATE is rejected without acquiring the generation row: its
-- AccessExclusive table lock is already held before a statement trigger runs.
CREATE TABLE network_alert_catalog_generation(id smallint PRIMARY KEY CHECK(id=1), revision bigint NOT NULL CHECK(revision>0));
INSERT INTO network_alert_catalog_generation VALUES(1,1);
CREATE FUNCTION network_alert_catalog_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE network_alert_catalog_generation SET revision=revision+1 WHERE id=1;
 IF NOT FOUND THEN RAISE EXCEPTION 'missing catalog generation'; END IF;
 RETURN NULL;
END; $$;
CREATE TRIGGER network_alert_catalog_release BEFORE INSERT OR UPDATE OR DELETE ON url_categorization_release FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_changed();
CREATE TRIGGER network_alert_catalog_domains BEFORE INSERT OR UPDATE OR DELETE ON url_category_domain_entries FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_changed();
CREATE TRIGGER network_alert_catalog_urls BEFORE INSERT OR UPDATE OR DELETE ON url_category_url_entries FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_changed();
CREATE TRIGGER network_alert_catalog_domain_overrides BEFORE INSERT OR UPDATE OR DELETE ON url_category_overrides_domain FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_changed();
CREATE TRIGGER network_alert_catalog_url_overrides BEFORE INSERT OR UPDATE OR DELETE ON url_category_overrides_url FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_changed();
CREATE TRIGGER network_alert_catalog_categories BEFORE INSERT OR UPDATE OR DELETE ON url_categories FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_changed();
CREATE TRIGGER network_alert_catalog_settings BEFORE INSERT OR UPDATE OR DELETE ON url_categorization_settings FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_changed();
CREATE FUNCTION network_alert_catalog_no_truncate() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'network catalog changes require scoped writes'; END; $$;
CREATE TRIGGER network_alert_catalog_no_truncate_0 BEFORE TRUNCATE ON url_categorization_release FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_no_truncate();
CREATE TRIGGER network_alert_catalog_no_truncate_1 BEFORE TRUNCATE ON url_category_domain_entries FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_no_truncate();
CREATE TRIGGER network_alert_catalog_no_truncate_2 BEFORE TRUNCATE ON url_category_url_entries FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_no_truncate();
CREATE TRIGGER network_alert_catalog_no_truncate_3 BEFORE TRUNCATE ON url_category_overrides_domain FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_no_truncate();
CREATE TRIGGER network_alert_catalog_no_truncate_4 BEFORE TRUNCATE ON url_category_overrides_url FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_no_truncate();
CREATE TRIGGER network_alert_catalog_no_truncate_5 BEFORE TRUNCATE ON url_categories FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_no_truncate();
CREATE TRIGGER network_alert_catalog_no_truncate_6 BEFORE TRUNCATE ON url_categorization_settings FOR EACH STATEMENT EXECUTE FUNCTION network_alert_catalog_no_truncate();
CREATE INDEX network_alert_domain_entry_lookup ON url_category_domain_entries(domain,category_id);
CREATE INDEX network_alert_domain_override_lookup ON url_category_overrides_domain(domain,category_id);
CREATE INDEX network_alert_url_override_lookup ON url_category_overrides_url(url_prefix,category_id);
CREATE INDEX network_alert_url_entry_lookup ON url_category_url_entries(url_prefix,category_id);

-- Defense in depth for every actual DELETE, including FK cascades. No late
-- household/user locks. Ordinary sweep callers take household first. Only
-- IDs/hash/deadline survive; first-earned cooldown carries no source content.
CREATE FUNCTION network_alert_source_deleted() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE s text; g uuid; d text; k text;
BEGIN
 IF TG_TABLE_NAME='network_dns_events' THEN s:='dns';g:='00000000-0000-0000-0000-000000000000';d:=NULL;k:='legacy_dns_unknown';
 ELSE s:='proxy';g:=OLD.gateway_id;d:=OLD.payload_sha256;k:='proxy_instance_v1'; END IF;
 IF OLD.observed_at+interval '2592060 seconds'>CURRENT_TIMESTAMP AND EXISTS(SELECT 1 FROM network_households WHERE id=OLD.household_id)
 AND NOT EXISTS(SELECT 1 FROM network_alert_admissions WHERE household_id=OLD.household_id AND source=s AND source_gateway=g AND event_id=OLD.event_id) THEN
  IF (SELECT count(*) FROM network_alert_admissions WHERE household_id=OLD.household_id)>=100000 THEN RAISE EXCEPTION 'network alert replay guard cap'; END IF;
  INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until,digest_kind)
  VALUES(OLD.household_id,s,g,OLD.event_id,d,OLD.observed_at,OLD.observed_at+interval '2592060 seconds',k);
 END IF;
 DELETE FROM network_alert_history WHERE household_id=OLD.household_id AND source=s AND source_gateway=g AND event_id=OLD.event_id;
 RETURN OLD;
END; $$;
CREATE TRIGGER network_alert_dns_deleted BEFORE DELETE ON network_dns_events FOR EACH ROW EXECUTE FUNCTION network_alert_source_deleted();
CREATE TRIGGER network_alert_proxy_deleted BEFORE DELETE ON network_proxy_events FOR EACH ROW EXECUTE FUNCTION network_alert_source_deleted();

-- Round-robin bounded idle sweeping; only a UUID cursor, no browsing content.
CREATE TABLE network_alert_retention_cursor(kind text PRIMARY KEY CHECK(kind IN ('dns_events','dns_batches','proxy')), last_household uuid NOT NULL);
INSERT INTO network_alert_retention_cursor VALUES('dns_events','00000000-0000-0000-0000-000000000000'),('dns_batches','00000000-0000-0000-0000-000000000000'),('proxy','00000000-0000-0000-0000-000000000000');

CREATE FUNCTION network_alert_gateway_deleted() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE network_alert_outbox o SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked'
 FROM network_alert_history h WHERE o.household_id=OLD.household_id AND h.household_id=o.household_id
 AND h.id=o.history_id AND h.gateway_id=OLD.id AND o.state IN ('pending','retry','sending');
 RETURN OLD;
END; $$;
CREATE TRIGGER network_alert_gateway_deleted BEFORE DELETE ON network_gateways FOR EACH ROW EXECUTE FUNCTION network_alert_gateway_deleted();
-- Application erasure must use scoped DELETE so row identities are retired.
-- DROP of an owned disposable test database is unaffected.
CREATE FUNCTION network_alert_scoped_delete_required() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'network source erasure requires scoped DELETE'; END; $$;
CREATE TRIGGER network_alert_dns_no_truncate BEFORE TRUNCATE ON network_dns_events FOR EACH STATEMENT EXECUTE FUNCTION network_alert_scoped_delete_required();
CREATE TRIGGER network_alert_proxy_no_truncate BEFORE TRUNCATE ON network_proxy_events FOR EACH STATEMENT EXECUTE FUNCTION network_alert_scoped_delete_required();
