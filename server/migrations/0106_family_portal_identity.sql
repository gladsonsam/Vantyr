-- Provider-owned family identities. No passwords, dashboard users/grants or
-- controller authorization are created by this migration or a portal login.
ALTER TABLE network_households
    ADD COLUMN family_portal_enabled BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN family_portal_revision BIGINT NOT NULL DEFAULT 0 CHECK (family_portal_revision >= 0);

CREATE TABLE network_family_members (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    issuer TEXT NOT NULL CHECK (octet_length(issuer) BETWEEN 1 AND 2048),
    subject TEXT NOT NULL CHECK (octet_length(subject) BETWEEN 1 AND 1024),
    display_name TEXT NOT NULL CHECK (octet_length(display_name) BETWEEN 1 AND 320),
    person_id UUID NULL,
    approved_at TIMESTAMPTZ NULL,
    revoked_at TIMESTAMPTZ NULL,
    revision BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK (approved_at IS NULL OR person_id IS NOT NULL),
    FOREIGN KEY (person_id, household_id) REFERENCES network_persons(id, household_id) ON DELETE CASCADE,
    UNIQUE (household_id, issuer, subject),
    UNIQUE (id, household_id)
);

CREATE TABLE network_family_logins (
    state_hash TEXT PRIMARY KEY CHECK (state_hash ~ '^[0-9a-f]{64}$'),
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    portal_revision BIGINT NOT NULL CHECK (portal_revision >= 0),
    browser_hash TEXT NOT NULL CHECK (browser_hash ~ '^[0-9a-f]{64}$'),
    config_hash TEXT NOT NULL CHECK (config_hash ~ '^[0-9a-f]{64}$'),
    nonce TEXT NOT NULL CHECK (octet_length(nonce) BETWEEN 32 AND 128),
    pkce_verifier TEXT NOT NULL CHECK (octet_length(pkce_verifier) BETWEEN 43 AND 128),
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX network_family_login_household ON network_family_logins(household_id);

CREATE TABLE network_family_sessions (
    token_hash TEXT PRIMARY KEY CHECK (token_hash ~ '^[0-9a-f]{64}$'),
    household_id UUID NOT NULL REFERENCES network_households(id) ON DELETE CASCADE,
    member_id UUID NOT NULL,
    config_hash TEXT NOT NULL CHECK (config_hash ~ '^[0-9a-f]{64}$'),
    csrf TEXT NOT NULL CHECK (octet_length(csrf) = 43),
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    expires_at TIMESTAMPTZ NOT NULL,
    CHECK (expires_at > created_at),
    FOREIGN KEY (member_id, household_id) REFERENCES network_family_members(id, household_id) ON DELETE CASCADE
);
CREATE INDEX network_family_session_member ON network_family_sessions(member_id, created_at);

-- Family setup reuses the current device credential engine. A live family
-- member and the exact parent-confirmed personal-device assignment remain the
-- authority; a member session/logout is not the lifetime of the phone setup.
ALTER TABLE network_home_proxy_devices
    ADD COLUMN family_member_id UUID NULL,
    ADD COLUMN family_member_revision BIGINT NULL,
    ADD COLUMN family_assignment_id UUID NULL,
    ADD CONSTRAINT home_proxy_family_scope CHECK (
        (family_member_id IS NULL AND family_member_revision IS NULL AND family_assignment_id IS NULL)
        OR (family_member_id IS NOT NULL AND family_member_revision IS NOT NULL AND family_member_revision >= 0 AND family_assignment_id IS NOT NULL)
    ),
    ADD FOREIGN KEY (family_member_id,household_id) REFERENCES network_family_members(id,household_id) ON DELETE CASCADE,
    ADD FOREIGN KEY (family_assignment_id,household_id) REFERENCES network_assignments(id,household_id) ON DELETE CASCADE;

-- One authority predicate for listing, enrollment, renewal and worker refresh.
CREATE VIEW network_family_device_assignments AS
SELECT m.id AS member_id,m.household_id,m.revision AS member_revision,
       a.id AS assignment_id,d.id AS device_id,d.label
FROM network_family_members m
JOIN network_assignments a ON a.person_id=m.person_id AND a.household_id=m.household_id
JOIN network_devices d ON d.id=a.device_id AND d.household_id=a.household_id
WHERE m.approved_at IS NOT NULL AND m.approved_at<=clock_timestamp() AND m.revoked_at IS NULL
  AND a.active AND a.role IN ('owner','member','managed')
  AND NOT d.shared AND d.device_type IN ('phone','tablet');

CREATE VIEW network_home_proxy_authorized AS
SELECT p.* FROM network_home_proxy_devices p
WHERE p.family_member_id IS NULL OR EXISTS (
    SELECT 1 FROM network_family_device_assignments a
    JOIN network_households h ON h.id=a.household_id AND h.phone_network_scope IS NOT NULL
    WHERE a.member_id=p.family_member_id AND a.household_id=p.household_id
      AND a.member_revision=p.family_member_revision AND a.assignment_id=p.family_assignment_id
      AND a.device_id=p.device_id
);
COMMENT ON VIEW network_home_proxy_authorized IS
'Current device capability authority. Family issuer membership/revision and exact parent assignment are checked on renewal/profile access and every bounded worker refresh; this is not person or installed-trust proof.';
