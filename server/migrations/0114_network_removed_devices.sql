-- Removal is reversible. Keep the discovery key and history so a router refresh
-- cannot silently recreate a removed device under a new ID.
ALTER TABLE network_devices ADD COLUMN removed_at TIMESTAMPTZ NULL;
