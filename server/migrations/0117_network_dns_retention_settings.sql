-- Household privacy choices may shorten the server's DNS retention ceilings.
CREATE TABLE network_dns_retention_settings (
    household_id UUID PRIMARY KEY REFERENCES network_households(id) ON DELETE CASCADE,
    version BIGINT NOT NULL CHECK(version > 0),
    keep_days BIGINT NOT NULL CHECK(keep_days BETWEEN 1 AND 30),
    max_queries BIGINT NOT NULL CHECK(max_queries BETWEEN 1 AND 50000)
);
