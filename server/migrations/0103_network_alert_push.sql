-- Explicit browser consent and immutable per-browser delivery attempts.
-- No endpoint, encryption key, domain or message body is copied into targets.
ALTER TABLE web_push_subscriptions
 ADD COLUMN material_revision bigint NOT NULL DEFAULT 1 CHECK(material_revision>0),
 ADD COLUMN material_changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 ADD COLUMN network_notifications_opt_in boolean NOT NULL DEFAULT false,
 ADD COLUMN agent_notifications_opt_in boolean NOT NULL DEFAULT true;

ALTER TABLE network_alert_outbox ADD COLUMN targets_sealed boolean NOT NULL DEFAULT false;
-- A Home admin's binding entry is not the recipient's consent. Only the
-- authenticated recipient's explicit enrollment stamps this timestamp.
ALTER TABLE network_alert_bindings ADD COLUMN recipient_opted_in_at timestamptz;
CREATE TABLE network_alert_push_targets (
 household_id uuid NOT NULL, job_id uuid NOT NULL, id uuid NOT NULL,
 subscription_id bigint NOT NULL,
 material_revision bigint NOT NULL CHECK(material_revision>0),
 material_sha256 text NOT NULL CHECK(material_sha256 ~ '^[0-9a-f]{64}$'),
 state text NOT NULL CHECK(state IN ('pending','sending','retry','accepted','cancelled','terminal','expired')),
 attempts integer NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 8),
 available_at timestamptz NOT NULL, expires_at timestamptz NOT NULL,
 lease_id uuid, lease_until timestamptz, accepted_at timestamptz,
 display_revoked boolean NOT NULL DEFAULT false,
 PRIMARY KEY(household_id,id), UNIQUE(household_id,job_id,subscription_id),
 FOREIGN KEY(household_id,job_id) REFERENCES network_alert_outbox(household_id,id) ON DELETE CASCADE,
 CHECK((state='sending' AND lease_id IS NOT NULL AND lease_until IS NOT NULL) OR
       (state<>'sending' AND lease_id IS NULL AND lease_until IS NULL)),
 CHECK((state='accepted') = (accepted_at IS NOT NULL))
);
CREATE INDEX network_alert_push_targets_due ON network_alert_push_targets(household_id,job_id,state,available_at);
CREATE INDEX network_alert_push_targets_subscription ON network_alert_push_targets(subscription_id,material_revision)
 WHERE state IN ('pending','sending','retry');
-- Application seals at most64 targets/job under the household lock. Existing
-- 4096 outbox cap bounds these rows to262144/Home; parent retention cascades.

CREATE FUNCTION network_push_material_version() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (NEW.user_id,NEW.endpoint,NEW.p256dh,NEW.auth,NEW.network_notifications_opt_in)
    IS DISTINCT FROM (OLD.user_id,OLD.endpoint,OLD.p256dh,OLD.auth,OLD.network_notifications_opt_in) THEN
  NEW.material_revision := OLD.material_revision+1;
  NEW.material_changed_at := clock_timestamp();
 ELSE
  NEW.material_revision := OLD.material_revision;
  NEW.material_changed_at := OLD.material_changed_at;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER network_push_material_version BEFORE UPDATE ON web_push_subscriptions
 FOR EACH ROW EXECUTE FUNCTION network_push_material_version();

CREATE FUNCTION network_push_cancel_material() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='DELETE' OR NEW.material_revision<>OLD.material_revision THEN
  UPDATE network_alert_push_targets SET display_revoked=true,
    state=CASE WHEN state IN ('pending','sending','retry') THEN 'cancelled' ELSE state END,
    lease_id=NULL,lease_until=NULL
   WHERE subscription_id=OLD.id AND material_revision=OLD.material_revision
    AND (state IN ('pending','sending','retry') OR NOT display_revoked);
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER network_push_cancel_material AFTER UPDATE OR DELETE ON web_push_subscriptions
 FOR EACH ROW EXECUTE FUNCTION network_push_cancel_material();

CREATE FUNCTION network_push_parent_state() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.state IN ('cancelled','expired','terminal') THEN
  UPDATE network_alert_push_targets SET state=CASE WHEN NEW.state='expired' THEN 'expired' ELSE 'cancelled' END,
    lease_id=NULL,lease_until=NULL
   WHERE household_id=NEW.household_id AND job_id=NEW.id AND state IN ('pending','sending','retry');
 END IF;
 IF NEW.state IN ('cancelled','expired') THEN
  UPDATE network_alert_push_targets SET display_revoked=true
   WHERE household_id=NEW.household_id AND job_id=NEW.id AND NOT display_revoked;
 END IF;
 IF NEW.expires_at<OLD.expires_at THEN
  UPDATE network_alert_push_targets SET expires_at=LEAST(expires_at,NEW.expires_at)
   WHERE household_id=NEW.household_id AND job_id=NEW.id;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER network_push_parent_state AFTER UPDATE ON network_alert_outbox
 FOR EACH ROW EXECUTE FUNCTION network_push_parent_state();
-- Subscription writers acquire only subscription -> target locks. In
-- particular, their triggers never update a parent job or acquire Home/user
-- locks. Dispatcher reads subscription material without locking it, commits
-- all Home/user/job/target transactions before I/O, and rechecks on completion.
