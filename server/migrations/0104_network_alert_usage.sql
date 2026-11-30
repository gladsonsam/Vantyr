-- Exact bounded usage, maintained in the same transactions as alert writes.
-- Avoid a growing COUNT(*) scan on every DNS/proxy observation. No payload or
-- replay identity is removed by this migration.
CREATE TABLE network_alert_usage (
 household_id uuid PRIMARY KEY REFERENCES network_households(id) ON DELETE CASCADE,
 rules bigint NOT NULL DEFAULT 0 CHECK(rules>=0),
 bindings bigint NOT NULL DEFAULT 0 CHECK(bindings>=0),
 admissions bigint NOT NULL DEFAULT 0 CHECK(admissions>=0),
 evaluations bigint NOT NULL DEFAULT 0 CHECK(evaluations>=0),
 cooldowns bigint NOT NULL DEFAULT 0 CHECK(cooldowns>=0),
 history bigint NOT NULL DEFAULT 0 CHECK(history>=0),
 outbox bigint NOT NULL DEFAULT 0 CHECK(outbox>=0),
 skipped_observations integer NOT NULL DEFAULT 0 CHECK(skipped_observations>=0),
 skipped_saturated boolean NOT NULL DEFAULT false,
 last_skipped_at timestamptz
);
INSERT INTO network_alert_usage(household_id,rules,bindings,admissions,evaluations,cooldowns,history,outbox)
 SELECT h.id,
  (SELECT count(*) FROM network_alert_rules r WHERE r.household_id=h.id),
  (SELECT count(*) FROM network_alert_bindings r WHERE r.household_id=h.id),
  (SELECT count(*) FROM network_alert_admissions r WHERE r.household_id=h.id),
  (SELECT count(*) FROM network_alert_evaluations r WHERE r.household_id=h.id),
  (SELECT count(*) FROM network_alert_cooldowns r WHERE r.household_id=h.id),
  (SELECT count(*) FROM network_alert_history r WHERE r.household_id=h.id),
  (SELECT count(*) FROM network_alert_outbox r WHERE r.household_id=h.id)
 FROM network_households h;

CREATE FUNCTION network_alert_usage_seed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO network_alert_usage(household_id) VALUES(NEW.id);
 RETURN NULL;
END $$;
CREATE TRIGGER network_alert_usage_seed AFTER INSERT ON network_households
 FOR EACH ROW EXECUTE FUNCTION network_alert_usage_seed();

CREATE FUNCTION network_alert_usage_change() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE h uuid; delta bigint; changed integer; column_name text := TG_ARGV[0];
BEGIN
 IF column_name NOT IN ('rules','bindings','admissions','evaluations','cooldowns','history','outbox') THEN
  RAISE EXCEPTION 'invalid alert usage coordinate';
 END IF;
 IF TG_OP='UPDATE' THEN
  IF NEW.household_id IS DISTINCT FROM OLD.household_id THEN
   RAISE EXCEPTION 'alert household coordinate is immutable';
  END IF;
  RETURN NEW;
 ELSIF TG_OP='INSERT' THEN h:=NEW.household_id; delta:=1;
 ELSE h:=OLD.household_id; delta:=-1;
 END IF;
 EXECUTE format('UPDATE network_alert_usage SET %I=%I+$1 WHERE household_id=$2',column_name,column_name)
  USING delta,h;
 GET DIAGNOSTICS changed=ROW_COUNT;
 -- Root deletion may already have cascaded the usage row. Missing accounting
 -- for a still-live Home is an integrity error, never an unbounded fallback.
 IF changed<>1 AND EXISTS(SELECT 1 FROM network_households WHERE id=h) THEN
  RAISE EXCEPTION 'alert usage coordinate missing';
 END IF;
 RETURN NULL;
END $$;

CREATE TRIGGER network_alert_usage_rules AFTER INSERT OR UPDATE OR DELETE ON network_alert_rules
 FOR EACH ROW EXECUTE FUNCTION network_alert_usage_change('rules');
CREATE TRIGGER network_alert_usage_bindings AFTER INSERT OR UPDATE OR DELETE ON network_alert_bindings
 FOR EACH ROW EXECUTE FUNCTION network_alert_usage_change('bindings');
CREATE TRIGGER network_alert_usage_admissions AFTER INSERT OR UPDATE OR DELETE ON network_alert_admissions
 FOR EACH ROW EXECUTE FUNCTION network_alert_usage_change('admissions');
CREATE TRIGGER network_alert_usage_evaluations AFTER INSERT OR UPDATE OR DELETE ON network_alert_evaluations
 FOR EACH ROW EXECUTE FUNCTION network_alert_usage_change('evaluations');
CREATE TRIGGER network_alert_usage_cooldowns AFTER INSERT OR UPDATE OR DELETE ON network_alert_cooldowns
 FOR EACH ROW EXECUTE FUNCTION network_alert_usage_change('cooldowns');
CREATE TRIGGER network_alert_usage_history AFTER INSERT OR UPDATE OR DELETE ON network_alert_history
 FOR EACH ROW EXECUTE FUNCTION network_alert_usage_change('history');
CREATE TRIGGER network_alert_usage_outbox AFTER INSERT OR UPDATE OR DELETE ON network_alert_outbox
 FOR EACH ROW EXECUTE FUNCTION network_alert_usage_change('outbox');
