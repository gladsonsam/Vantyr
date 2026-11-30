-- Saved parent configuration, not a router-change approval or device identity.
-- No default range/SSID is inferred and no existing phone is silently enabled.
ALTER TABLE network_households ADD COLUMN phone_network_scope JSONB NULL
 CHECK(phone_network_scope IS NULL OR
       (jsonb_typeof(phone_network_scope)='object' AND octet_length(phone_network_scope::text)<=8192));
