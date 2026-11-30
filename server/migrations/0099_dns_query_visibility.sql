-- Migration 0099: additive DNS query-visibility fields.
--
-- ROOT reserved this number exclusively. 0096 (proxy) and 0098 (alerts) are
-- untouched; no other migration number or existing table is claimed here.
--
-- Every change is additive and NULLable: existing rows keep their values, old
-- readers keep working, and there is no backfill, no new person/device FK, no
-- new index and no credential change. Nothing writes policy, management
-- config, heartbeat reports, desired assignments or BYOD state.
--
-- A stored row remains a WORKER OBSERVATION of a DNS query. A NULL policy
-- decision is explicit unknown, withheld before policy actually ran, never a
-- fabricated ALLOW. A NULL name means the question is WITHHELD (pre-policy
-- BADVERS/admission, malformed or no question), not that it was malformed, and
-- never an invented domain. No person id, URL, path, body, header, credential,
-- private verification nonce or proof is stored.

-- ─── Actual response facts, separate from the policy decision ───────────────

ALTER TABLE network_dns_events
    ADD COLUMN IF NOT EXISTS client_addr TEXT NULL,
    ADD COLUMN IF NOT EXISTS response_rcode INTEGER NULL,
    ADD COLUMN IF NOT EXISTS response_outcome TEXT NULL,
    ADD COLUMN IF NOT EXISTS response_error TEXT NULL;

-- Canonical IP literal only (IPv4 or IPv6), bounded to 45 chars. The hex/dot/
-- colon charset rejects URLs, hostnames, query strings and secret markers.
COMMENT ON COLUMN network_dns_events.client_addr IS
    'Observed network client address (canonical IP literal). Network evidence only: never a person, no hostname/URL, no port.';

-- Maintained numeric RCODE in 0..4095. Extended codes are valid and are NOT
-- truncated into a closed name list; NULL means the code was not observed.
COMMENT ON COLUMN network_dns_events.response_rcode IS
    'Actual DNS response RCODE as a maintained integer 0..4095; NULL when not observed. Distinct from the policy allow/deny decision.';

COMMENT ON COLUMN network_dns_events.response_outcome IS
    'Actual response outcome from the maintained send/response seam, not the chosen policy decision.';

COMMENT ON COLUMN network_dns_events.response_error IS
    'Opaque bounded error code from the maintained seam, never free text or a secret.';

ALTER TABLE network_dns_events
    DROP CONSTRAINT IF EXISTS network_dns_events_client_addr_bounded;
ALTER TABLE network_dns_events
    ADD CONSTRAINT network_dns_events_client_addr_bounded CHECK (
        client_addr IS NULL OR (
            length(client_addr) BETWEEN 1 AND 45
            AND client_addr ~ '^[0-9A-Fa-f:.]+$'
        )
    );

ALTER TABLE network_dns_events
    DROP CONSTRAINT IF EXISTS network_dns_events_rcode_bounded;
ALTER TABLE network_dns_events
    ADD CONSTRAINT network_dns_events_rcode_bounded CHECK (
        response_rcode IS NULL OR (response_rcode BETWEEN 0 AND 4095)
    );

ALTER TABLE network_dns_events
    DROP CONSTRAINT IF EXISTS network_dns_events_outcome_bounded;
ALTER TABLE network_dns_events
    ADD CONSTRAINT network_dns_events_outcome_bounded CHECK (
        response_outcome IS NULL OR response_outcome IN (
            'answered', 'denied', 'error', 'send_failed', 'encode_failed',
            'no_response', 'not_processed'
        )
    );

ALTER TABLE network_dns_events
    DROP CONSTRAINT IF EXISTS network_dns_events_error_bounded;
ALTER TABLE network_dns_events
    ADD CONSTRAINT network_dns_events_error_bounded CHECK (
        response_error IS NULL OR response_error IN (
            'send_failed', 'encode_failed', 'no_response', 'parse_failed'
        )
    );

-- ─── Absent question / no policy decision are explicit NULL ─────────────────

ALTER TABLE network_dns_events ALTER COLUMN name DROP NOT NULL;
ALTER TABLE network_dns_events ALTER COLUMN query_type DROP NOT NULL;
ALTER TABLE network_dns_events ALTER COLUMN allow DROP NOT NULL;

-- Make the nullable intent explicit. A NULL question or decision passes;
-- non-null values keep the exact same bounds and secret rejection as before.
ALTER TABLE network_dns_events
    DROP CONSTRAINT IF EXISTS network_dns_events_name_bounded;
ALTER TABLE network_dns_events
    ADD CONSTRAINT network_dns_events_name_bounded CHECK (
        name IS NULL OR (
            length(name) BETWEEN 1 AND 253
            AND name !~* '(://|@|\?|#|[[:cntrl:]]|password|passwd|secret|token|api_key|apikey|authorization|bearer |cookie|credential|private_key|session_id)'
        )
    );

ALTER TABLE network_dns_events
    DROP CONSTRAINT IF EXISTS network_dns_events_query_type_bounded;
ALTER TABLE network_dns_events
    ADD CONSTRAINT network_dns_events_query_type_bounded CHECK (
        query_type IS NULL OR query_type IN (
            'A','AAAA','CNAME','SOA','TXT','MX','SRV','NS','PTR','CAA','SVCB',
            'HTTPS','DNAME','DS','DNSKEY','ANY'
        )
    );

COMMENT ON COLUMN network_dns_events.name IS
    'DNS query name or NULL when the message has no question (malformed/no-question/BADVERS/admission deny). Never a fabricated domain.';
COMMENT ON COLUMN network_dns_events.query_type IS
    'DNS query type or NULL when the message has no question.';
COMMENT ON COLUMN network_dns_events.allow IS
    'Legacy policy decision. NULL is explicit unknown before policy evaluation; never a fabricated ALLOW.';

-- ─── Validity matrix (strict for v2 rows, tolerant of legacy rows) ───────────

ALTER TABLE network_dns_events
    DROP CONSTRAINT IF EXISTS network_dns_events_visibility_valid;
ALTER TABLE network_dns_events
    ADD CONSTRAINT network_dns_events_visibility_valid CHECK (
        -- Rows written before this migration have all four new fields NULL.
        -- They stay valid; there is no backfill and no rewrite of old rows.
        response_outcome IS NULL
        OR (
            -- Question withheld and policy decision withheld happen together
            -- (pre-policy) or not at all (post-policy). A NULL decision is
            -- explicit unknown, never a fabricated ALLOW.
            (name IS NULL) = (query_type IS NULL)
            AND (name IS NULL) = (allow IS NULL)
            AND (
                (
                    -- Pre-policy path: reason is one of the bounded tokens.
                    -- The question may exist on the wire but is WITHHELD here;
                    -- it is not declared malformed.
                    name IS NULL
                    AND reason_code IN (
                        'malformed', 'non_query', 'badvers',
                        'admission_limited', 'admission_full',
                        'admission_any_guard'
                    )
                    AND response_outcome IN (
                        'not_processed', 'denied', 'send_failed',
                        'encode_failed', 'no_response'
                    )
                    AND (
                        (
                            -- No maintained response was produced: no RCODE,
                            -- and the matching static error code is recorded.
                            response_outcome IN ('send_failed', 'encode_failed', 'no_response')
                            AND response_rcode IS NULL
                            AND response_error = response_outcome
                        )
                        OR
                        (
                            -- An actual response was sent (BADVERS -> denied
                            -- with RCODE 16, admission -> denied with 5,
                            -- malformed/non-query -> not_processed). A NULL
                            -- RCODE here means the seam could not prove that
                            -- a response was produced: genuinely unknown.
                            response_outcome IN ('not_processed', 'denied')
                        )
                    )
                )
                OR
                (
                    -- Known policy path: real question and real decision.
                    name IS NOT NULL
                    AND response_outcome IN (
                        'answered', 'denied', 'error', 'send_failed',
                        'encode_failed', 'no_response'
                    )
                    AND (
                        (
                            response_outcome IN ('send_failed', 'encode_failed', 'no_response')
                            AND response_rcode IS NULL
                            AND response_error = response_outcome
                        )
                        OR
                        (
                            response_outcome IN ('answered', 'denied', 'error')
                            AND response_rcode IS NOT NULL
                            AND response_error IS NULL
                        )
                    )
                )
            )
        )
    );

-- reason_code, protocol, cache_state and every other existing column keep
-- their NOT NULL constraints and checks. Existing retention, cascades and
-- tenant/auth scoping are unchanged.

-- ─── Latest events-only reporter observation (one row per DNS gateway) ───────

-- A REPORTER OBSERVATION of the worker's own queue health, not a heartbeat,
-- not a probe, not an online/offline/coverage/enforcement claim. One latest
-- row per household+gateway; no history, no backfill, no extra index, no
-- actor id, client IP, qname or policy material. Bounded by the household's
-- gateway rows, with cascades that preserve account closure.
CREATE TABLE IF NOT EXISTS network_dns_reporter_reports (
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    gateway_id UUID NOT NULL,
    -- Exact credential that delivered the report: provenance and a live
    -- revocation/expiry/scope check on every read. An old row cannot claim
    -- to be a current report after its credential is rotated or revoked.
    credential_id UUID NOT NULL,
    kind TEXT NOT NULL DEFAULT 'dns' CHECK (kind = 'dns'),
    boot_id UUID NOT NULL,
    -- Worker-owned clocks. Never used for authentication.
    observed_at TIMESTAMPTZ NOT NULL,
    last_accepted_at TIMESTAMPTZ NULL,
    -- Server clock at authenticated receipt. Exposed as last_reporter_report_at.
    received_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    -- U31 range, saturating at the producer; never a wrap or implicit narrowing.
    emitted BIGINT NOT NULL CHECK (emitted BETWEEN 0 AND 2147483647),
    sent BIGINT NOT NULL CHECK (sent BETWEEN 0 AND 2147483647),
    acked BIGINT NOT NULL CHECK (acked BETWEEN 0 AND 2147483647),
    rejected BIGINT NOT NULL CHECK (rejected BETWEEN 0 AND 2147483647),
    dropped_retry BIGINT NOT NULL CHECK (dropped_retry BETWEEN 0 AND 2147483647),
    lost_queue BIGINT NOT NULL CHECK (lost_queue BETWEEN 0 AND 2147483647),
    invalid BIGINT NOT NULL CHECK (invalid BETWEEN 0 AND 2147483647),
    counters_saturated BOOLEAN NOT NULL DEFAULT false,
    prior_run_losses_unknown BOOLEAN NOT NULL DEFAULT true CHECK (prior_run_losses_unknown),

    PRIMARY KEY (household_id, gateway_id),
    CONSTRAINT network_dns_reporter_reports_credential_scope
        FOREIGN KEY (credential_id, household_id, gateway_id)
        REFERENCES network_gateway_credentials(id, household_id, gateway_id) ON DELETE CASCADE,
    CONSTRAINT network_dns_reporter_reports_gateway_scope
        FOREIGN KEY (gateway_id, household_id, kind)
        REFERENCES network_gateways(id, household_id, kind) ON DELETE CASCADE,
    CONSTRAINT network_dns_reporter_reports_window_bounded
        CHECK (last_accepted_at IS NULL OR last_accepted_at <= observed_at + interval '60 seconds')
);

COMMENT ON TABLE network_dns_reporter_reports IS
    'Latest events-only reporter observation. Not a heartbeat, probe, online claim, coverage proof or enforcement signal.';
COMMENT ON COLUMN network_dns_reporter_reports.received_at IS
    'Server clock at authenticated receipt; exposed as last_reporter_report_at, distinct from event activity and from worker clocks.';
COMMENT ON COLUMN network_dns_reporter_reports.counters_saturated IS
    'True when any producer counter hit its U31 cap and saturated; no wrap or implicit narrowing.';
