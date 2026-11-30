-- Reversible presentation groups. Original identities, history, rules and
-- credentials remain attached to their original inventory devices.
CREATE TABLE network_device_links (
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    primary_device_id UUID NOT NULL,
    secondary_device_id UUID NOT NULL,
    created_by UUID REFERENCES dashboard_users(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (household_id, secondary_device_id),
    CHECK (primary_device_id <> secondary_device_id),
    FOREIGN KEY (primary_device_id, household_id) REFERENCES network_devices(id, household_id) ON DELETE CASCADE,
    FOREIGN KEY (secondary_device_id, household_id) REFERENCES network_devices(id, household_id) ON DELETE CASCADE
);
CREATE INDEX network_device_links_primary ON network_device_links(household_id,primary_device_id);
