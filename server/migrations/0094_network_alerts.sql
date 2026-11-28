-- Migration 0094: household network-alert persistence foundation.
-- Source slice only: no routes, intake hooks or external dispatcher enabled.
-- 0093 publisher attribution is immutable. Later extensions require coordinated
-- forward migrations before any production enablement; no schema-absence bypass.
-- User coordinates: network_alert_bindings.recipient_user_id and approved_by.
-- Required prefix: global advisory lock (when used by the operation) -> sorted
-- households -> users -> sorted dashboard origins -> downstream alert rows.
-- Both recipient and approving admin join lifecycle discovery/prelocks before
-- DDL application. Never add a needed user lock after origins/downstream rows.
CREATE TABLE network_alert_bindings (
 household_id uuid NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
 id uuid NOT NULL, recipient_user_id uuid NOT NULL REFERENCES dashboard_users(id) ON DELETE CASCADE,
 kind text NOT NULL CHECK(kind IN ('user_push','global_provider')),
 provider_id text NOT NULL CHECK(provider_id IN ('web_push','email','slack','discord','teams','telegram','ntfy','pushover','webhook','home_assistant')),
 approved_by uuid REFERENCES dashboard_users(id) ON DELETE CASCADE,
 enabled boolean NOT NULL DEFAULT true,
 PRIMARY KEY(household_id,id),
 UNIQUE(household_id,recipient_user_id,kind,provider_id),
 CHECK((kind='user_push' AND provider_id='web_push' AND approved_by IS NULL) OR
       (kind='global_provider' AND provider_id<>'web_push' AND approved_by IS NOT NULL))
);
CREATE INDEX network_alert_bindings_recipient_household ON network_alert_bindings(recipient_user_id,household_id);
CREATE INDEX network_alert_bindings_approver_household ON network_alert_bindings(approved_by,household_id) WHERE approved_by IS NOT NULL;
CREATE UNIQUE INDEX network_alert_one_global_provider ON network_alert_bindings(household_id,provider_id) WHERE kind='global_provider';
CREATE TABLE network_alert_rules (
 household_id uuid NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
 id uuid NOT NULL, revision bigint NOT NULL CHECK(revision>0), body jsonb NOT NULL,
 created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL,
 PRIMARY KEY(household_id,id), CHECK(octet_length(body::text)<=65536)
);
CREATE TABLE network_alert_admissions (
 household_id uuid NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
 source text NOT NULL CHECK(source IN ('dns','proxy')),
 source_gateway uuid NOT NULL, event_id uuid NOT NULL,
 payload_sha256 text NOT NULL CHECK(payload_sha256 ~ '^[0-9a-f]{64}$'),
 observed_at timestamptz NOT NULL, dedupe_until timestamptz NOT NULL,
 PRIMARY KEY(household_id,source,source_gateway,event_id),
 CHECK((source='dns' AND source_gateway='00000000-0000-0000-0000-000000000000') OR
       (source='proxy' AND source_gateway<>'00000000-0000-0000-0000-000000000000')),
 CHECK(dedupe_until=observed_at+interval '2592060 seconds')
);
CREATE INDEX ON network_alert_admissions(household_id,dedupe_until);
CREATE TABLE network_alert_evaluations (
 household_id uuid NOT NULL, source text NOT NULL, source_gateway uuid NOT NULL, event_id uuid NOT NULL,
 rule_id uuid NOT NULL, rule_revision bigint NOT NULL CHECK(rule_revision>0),
 outcome text NOT NULL CHECK(outcome IN ('matched','not_matched','not_evaluable','cooldown')),
 PRIMARY KEY(household_id,source,source_gateway,event_id,rule_id),
 FOREIGN KEY(household_id,source,source_gateway,event_id)
 REFERENCES network_alert_admissions(household_id,source,source_gateway,event_id) ON DELETE CASCADE
);
CREATE TABLE network_alert_cooldowns (
 household_id uuid NOT NULL, rule_id uuid NOT NULL, subject_id uuid NOT NULL,
 next_allowed_at timestamptz NOT NULL,
 PRIMARY KEY(household_id,rule_id,subject_id),
 FOREIGN KEY(household_id,rule_id) REFERENCES network_alert_rules(household_id,id) ON DELETE CASCADE
);
CREATE TABLE network_alert_history (
 household_id uuid NOT NULL, id uuid NOT NULL, rule_id uuid NOT NULL,
 rule_revision bigint NOT NULL CHECK(rule_revision>0),
 source text NOT NULL, source_gateway uuid NOT NULL, event_id uuid NOT NULL,
 gateway_id uuid NOT NULL, device_id uuid,
 observed_at timestamptz NOT NULL, received_at timestamptz NOT NULL,
 matched_at timestamptz NOT NULL, expires_at timestamptz NOT NULL, payload jsonb NOT NULL,
 PRIMARY KEY(household_id,id),
 UNIQUE(household_id,source,source_gateway,event_id,rule_id),
 FOREIGN KEY(household_id,source,source_gateway,event_id)
 REFERENCES network_alert_admissions(household_id,source,source_gateway,event_id) ON DELETE CASCADE,
 CHECK(octet_length(payload::text)<=16384), CHECK(expires_at>observed_at)
);
CREATE INDEX ON network_alert_history(household_id,expires_at);
CREATE TABLE network_alert_outbox (
 household_id uuid NOT NULL, id uuid NOT NULL, history_id uuid NOT NULL, binding_id uuid NOT NULL,
 state text NOT NULL CHECK(state IN ('pending','sending','retry','delivered','terminal','cancelled','expired')),
 attempts integer NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 8),
 available_at timestamptz NOT NULL, expires_at timestamptz NOT NULL,
 lease_id uuid, lease_until timestamptz, last_error_code text,
 PRIMARY KEY(household_id,id), UNIQUE(household_id,history_id,binding_id),
 FOREIGN KEY(household_id,history_id) REFERENCES network_alert_history(household_id,id) ON DELETE CASCADE,
 FOREIGN KEY(household_id,binding_id) REFERENCES network_alert_bindings(household_id,id) ON DELETE CASCADE,
 CHECK((state='sending' AND lease_id IS NOT NULL AND lease_until IS NOT NULL) OR
       (state<>'sending' AND lease_id IS NULL AND lease_until IS NULL)),
 CHECK(last_error_code IS NULL OR last_error_code IN ('retryable','terminal','attempt_limit','revoked','rule_deleted'))
);
CREATE INDEX ON network_alert_outbox(household_id,state,available_at);
-- Counts are enforced transactionally under the existing household row lock:
-- 64 rules, 256 bindings, 100000 live admissions, 262144 evaluations,
-- 4096 cooldown buckets, 5000 history rows, 4096 outbox rows per household.
-- Backpressure is an error that rolls back the admission, never eviction of a
-- still-replay-eligible admission. All rows/jobs are bounded; prune terminal
-- history by source privacy rules, not opportunistically to bypass caps.
-- IDs/digest/time only in admissions; never URL/path/snippet there.
-- Rules intentionally have no actor-user FK. Bindings are the ONLY new direct
-- account coordinates; lifecycle discovery must also follow outbox binding FKs.
-- No source-event FK: DNS/proxy retention owners MUST call source-erasure/
-- shorten hooks in their transactions before schema integration. History rule
-- id is an immutable snapshot, deliberately no live rule FK/re-attribution.
