-- Stop the new server/DNS before rollback. This is a narrow, guarded reversal
-- of migration0100 only. Never restore an old database dump over newer data.
BEGIN;
LOCK TABLE network_gateway_credentials IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
  IF (SELECT max(version) FROM _sqlx_migrations) <> 100
     OR EXISTS (SELECT 1 FROM _sqlx_migrations WHERE NOT success)
     OR NOT EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version=100 AND encode(checksum,'hex')='9060372bb31389891dfe8afd2341855ed98086acc3ad5e5886cdba84f2eca5cfe0d2bd3b6c299e3e986345a6fb13d48e') THEN
    RAISE EXCEPTION 'Migration state differs; use a compatible image or a reviewed forward fix';
  END IF;
  IF EXISTS (SELECT 1 FROM network_gateway_credentials WHERE 'renew_worker_credential'=ANY(allowed_commands)) THEN
    RAISE EXCEPTION 'Renewable credentials exist; keep a compatible image instead of discarding authority';
  END IF;
END $$;
ALTER TABLE network_gateway_credentials DROP CONSTRAINT network_gateway_commands_bounded;
ALTER TABLE network_gateway_credentials ADD CONSTRAINT network_gateway_commands_bounded CHECK (
 cardinality(allowed_commands) BETWEEN 1 AND 8 AND allowed_commands <@ ARRAY[
  'heartbeat','read_policy','read_dns_management','report_dns_status','report_dns_events',
  'introspect_proxy','report_proxy_events','read_proxy_runtime','report_proxy_runtime'
 ]::text[]
);
DELETE FROM _sqlx_migrations WHERE version=100;
COMMIT;
