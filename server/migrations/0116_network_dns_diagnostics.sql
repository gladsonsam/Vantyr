-- Bounded, explicitly requested diagnostics, delivered only to the selected DNS gateway.
CREATE TABLE network_dns_diagnostics (
    id UUID PRIMARY KEY,
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    gateway_id UUID NOT NULL,
    kind TEXT NOT NULL DEFAULT 'dns' CHECK (kind = 'dns'),
    target TEXT NOT NULL DEFAULT 'gateway' CHECK(target IN ('gateway','upstream')),
    requested_by UUID REFERENCES dashboard_users(id) ON DELETE SET NULL,
    name TEXT NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 253),
    record_type TEXT NOT NULL CHECK (record_type IN ('A','AAAA','CNAME','TXT','MX','NS','HTTPS')),
    requested_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    delivered_at TIMESTAMPTZ,
    result JSONB CHECK (result IS NULL OR octet_length(result::text) <= 16384),
    received_at TIMESTAMPTZ,
    FOREIGN KEY (gateway_id, household_id, kind) REFERENCES network_gateways(id, household_id, kind) ON DELETE CASCADE,
    CHECK (expires_at > requested_at)
);
CREATE INDEX network_dns_diagnostics_pending ON network_dns_diagnostics(household_id,gateway_id,requested_at) WHERE result IS NULL;
