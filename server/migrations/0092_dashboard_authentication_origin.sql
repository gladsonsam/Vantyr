-- Authentication provenance belongs to the exact dashboard session, not an
-- account's linked identities. Historical rows deliberately remain unknown.
ALTER TABLE dashboard_sessions
    ADD COLUMN authentication_method TEXT NOT NULL DEFAULT 'unknown',
    ADD COLUMN oidc_issuer TEXT,
    ADD COLUMN oidc_subject TEXT,
    ADD COLUMN authenticated_at TIMESTAMPTZ,
    ADD CONSTRAINT dashboard_sessions_authentication_origin CHECK (
        (authentication_method = 'unknown' AND oidc_issuer IS NULL
            AND oidc_subject IS NULL AND authenticated_at IS NULL)
        OR (authentication_method = 'local' AND oidc_issuer IS NULL
            AND oidc_subject IS NULL AND authenticated_at IS NOT NULL)
        OR (authentication_method = 'oidc'
            AND oidc_issuer IS NOT NULL AND oidc_subject IS NOT NULL
            AND octet_length(oidc_issuer) BETWEEN 1 AND 2048
            AND octet_length(oidc_subject) BETWEEN 1 AND 1024
            AND authenticated_at IS NOT NULL)
    );

-- A live row cannot be promoted, rebound or extended after authentication.
-- Activity touches and shortening expiry remain permitted. Logout deletes it.
CREATE FUNCTION dashboard_session_origin_immutable() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.user_id IS DISTINCT FROM OLD.user_id
       OR NEW.token_sha256_hex IS DISTINCT FROM OLD.token_sha256_hex
       OR NEW.authentication_method IS DISTINCT FROM OLD.authentication_method
       OR NEW.oidc_issuer IS DISTINCT FROM OLD.oidc_issuer
       OR NEW.oidc_subject IS DISTINCT FROM OLD.oidc_subject
       OR NEW.authenticated_at IS DISTINCT FROM OLD.authenticated_at
       OR NEW.created_at IS DISTINCT FROM OLD.created_at
       OR NEW.expires_at > OLD.expires_at THEN
        RAISE EXCEPTION 'dashboard session authentication origin is immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER dashboard_session_origin_no_update
BEFORE UPDATE ON dashboard_sessions FOR EACH ROW
EXECUTE FUNCTION dashboard_session_origin_immutable();

-- No backfill: old oidc_session labels are not authentication evidence.
-- Deleting the origin preserves network history but removes its authority.
ALTER TABLE network_enrollment_grants
    ADD COLUMN dashboard_session_id BIGINT
        REFERENCES dashboard_sessions(id) ON DELETE SET NULL;
ALTER TABLE network_verified_sessions
    ADD COLUMN dashboard_session_id BIGINT
        REFERENCES dashboard_sessions(id) ON DELETE SET NULL;
CREATE INDEX network_enrollment_grants_dashboard_origin
    ON network_enrollment_grants(dashboard_session_id)
    WHERE dashboard_session_id IS NOT NULL;
CREATE INDEX network_verified_sessions_dashboard_origin
    ON network_verified_sessions(dashboard_session_id)
    WHERE dashboard_session_id IS NOT NULL;
