-- Renewable appliance service credentials are an explicit administrator grant.
-- Existing command arrays, expiry times and revocations remain unchanged.
ALTER TABLE network_gateway_credentials
    DROP CONSTRAINT network_gateway_commands_bounded;
ALTER TABLE network_gateway_credentials
    ADD CONSTRAINT network_gateway_commands_bounded CHECK (
        cardinality(allowed_commands) BETWEEN 1 AND 8
        AND allowed_commands <@ ARRAY[
            'heartbeat', 'read_policy', 'read_dns_management',
            'report_dns_status', 'report_dns_events', 'introspect_proxy',
            'report_proxy_events', 'read_proxy_runtime', 'report_proxy_runtime',
            'renew_worker_credential'
        ]::text[]
    );
