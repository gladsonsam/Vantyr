-- One family profile, optionally linked to a sign-in account. Preserve IDs and
-- all existing device/policy/history references; never merge by name or email.
ALTER TABLE dashboard_users ADD COLUMN login_enabled BOOLEAN NOT NULL DEFAULT true;
ALTER TABLE dashboard_users ADD CONSTRAINT parent_login_enabled CHECK(role <> 'admin' OR login_enabled);
ALTER TABLE network_persons ADD COLUMN account_user_id UUID REFERENCES dashboard_users(id) ON DELETE SET NULL;
ALTER TABLE network_persons ADD COLUMN directory_issuer TEXT;
ALTER TABLE network_persons ADD COLUMN directory_subject TEXT;
ALTER TABLE network_persons ADD CONSTRAINT person_directory_pair CHECK ((directory_issuer IS NULL AND directory_subject IS NULL) OR (octet_length(directory_issuer) BETWEEN 1 AND 2048 AND octet_length(directory_subject) BETWEEN 1 AND 1024));
CREATE UNIQUE INDEX network_person_account ON network_persons(household_id,account_user_id) WHERE account_user_id IS NOT NULL;
CREATE UNIQUE INDEX network_person_directory ON network_persons(household_id,directory_issuer,directory_subject) WHERE directory_issuer IS NOT NULL;
ALTER TABLE dashboard_identities ALTER COLUMN last_login_at DROP NOT NULL;
ALTER TABLE dashboard_identities ALTER COLUMN last_login_at DROP DEFAULT;
CREATE TABLE dashboard_people_settings (singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK(singleton), managed_signin BOOLEAN NOT NULL DEFAULT false, directory_synced_at TIMESTAMPTZ);
INSERT INTO dashboard_people_settings(singleton) VALUES(true);
-- Reuse only a unique, previously verified family identity link.
DO $$ DECLARE h UUID; u RECORD; p UUID; BEGIN
 SELECT id INTO h FROM network_households WHERE is_default;
 IF h IS NOT NULL THEN
  FOR u IN SELECT * FROM dashboard_users ORDER BY id LOOP
   SELECT min(f.person_id::text)::uuid INTO p FROM network_family_members f JOIN dashboard_identities i ON i.issuer=f.issuer AND i.subject=f.subject WHERE f.household_id=h AND i.user_id=u.id AND f.person_id IS NOT NULL HAVING count(DISTINCT f.person_id)=1;
   IF p IS NOT NULL AND NOT EXISTS(SELECT 1 FROM network_persons WHERE id=p AND account_user_id IS NOT NULL) THEN
    UPDATE network_persons SET account_user_id=u.id WHERE id=p AND household_id=h;
   ELSE
    INSERT INTO network_persons(household_id,display_name,account_user_id) VALUES(h,COALESCE(NULLIF(u.display_name,''),u.username),u.id);
   END IF;
  END LOOP;
 END IF;
END $$;
-- Serialize session issuance with disabling an account, including races in an
-- already verified local/OIDC callback. No session may be issued while disabled.
CREATE FUNCTION require_enabled_dashboard_login() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM id FROM dashboard_users WHERE id=NEW.user_id AND login_enabled FOR SHARE;
 IF NOT FOUND THEN RAISE EXCEPTION 'Sign-in is disabled' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER enabled_dashboard_session BEFORE INSERT ON dashboard_sessions FOR EACH ROW EXECUTE FUNCTION require_enabled_dashboard_login();
ALTER TABLE network_persons ADD COLUMN directory_active BOOLEAN;
