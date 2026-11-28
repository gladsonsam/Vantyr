//! Ordinary sequential regression SOURCE, unrun. Requires coherent assembly of
//! 0089/0090/0091/0093/0094, not a feature-off fixture or production authority proof.
use super::*;

async fn account(pool: &PgPool, role: &str) -> Uuid {
    fixture_create(pool, &Uuid::new_v4().to_string(), "unusable", role, "")
        .await
        .unwrap()
}

struct Fixture {
    admin: Uuid,
    user: Uuid,
    hid: Uuid,
    binding: Uuid,
    enrollment: Uuid,
    grant: Uuid,
    verified: Uuid,
    credential: Uuid,
    evidence: Uuid,
    proxy_session: Uuid,
    approval: Uuid,
}

async fn fixture(pool: &PgPool) -> Fixture {
    let admin = account(pool, "admin").await;
    let user = account(pool, "viewer").await;
    let hid: Uuid = sqlx::query_scalar("INSERT INTO network_households(name,created_by) VALUES('lifecycle fixture',$1) RETURNING id")
        .bind(user).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_admin'),($1,$3,'network_enroll')")
        .bind(hid).bind(admin).bind(user).execute(pool).await.unwrap();
    let person: Uuid = sqlx::query_scalar(
        "INSERT INTO network_persons(household_id,display_name) VALUES($1,'fixture') RETURNING id",
    )
    .bind(hid)
    .fetch_one(pool)
    .await
    .unwrap();
    let device: Uuid = sqlx::query_scalar("INSERT INTO network_devices(household_id,canonical_key,label) VALUES($1,$2,'fixture') RETURNING id")
        .bind(hid).bind(Uuid::new_v4().to_string()).fetch_one(pool).await.unwrap();
    let binding: Uuid = sqlx::query_scalar("INSERT INTO network_principal_bindings(household_id,dashboard_user,person_id) VALUES($1,$2,$3) RETURNING id")
        .bind(hid).bind(user).bind(person).fetch_one(pool).await.unwrap();
    let enrollment: Uuid = sqlx::query_scalar("INSERT INTO network_device_enrollments(household_id,binding_id,device_id,generation) VALUES($1,$2,$3,1) RETURNING id")
        .bind(hid).bind(binding).bind(device).fetch_one(pool).await.unwrap();
    // Both expired roots are removed, including unknown and local provenance.
    let origin: i64 = sqlx::query_scalar("INSERT INTO dashboard_sessions(token_sha256_hex,user_id,expires_at,csrf_token) VALUES($1,$2,NOW()-INTERVAL '1 hour','csrf') RETURNING id")
        .bind(Uuid::new_v4().to_string()).bind(user).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO dashboard_sessions(token_sha256_hex,user_id,expires_at,csrf_token,authentication_method,authenticated_at) VALUES($1,$2,NOW()-INTERVAL '1 hour','csrf','local',NOW()-INTERVAL '2 hours')")
        .bind(Uuid::new_v4().to_string()).bind(user).execute(pool).await.unwrap();
    let grant: Uuid = sqlx::query_scalar("INSERT INTO network_enrollment_grants(household_id,binding_id,device_enrollment_id,device_id,dashboard_user,person_id,generation,purpose,secret_hash,expires_at,dashboard_session_id) VALUES($1,$2,$3,$4,$5,$6,1,'proxy_setup',$7,NOW()+INTERVAL '1 hour',$8) RETURNING id")
        .bind(hid).bind(binding).bind(enrollment).bind(device).bind(user).bind(person)
        .bind("a".repeat(64)).bind(origin).fetch_one(pool).await.unwrap();
    let verified: Uuid = sqlx::query_scalar("INSERT INTO network_verified_sessions(household_id,binding_id,device_id,dashboard_user,person_id,generation,purpose,verification_method,expires_at,dashboard_session_id) VALUES($1,$2,$3,$4,$5,1,'proxy_setup','oidc_session',NOW()+INTERVAL '1 hour',$6) RETURNING id")
        .bind(hid).bind(binding).bind(device).bind(user).bind(person).bind(origin).fetch_one(pool).await.unwrap();
    let credential: Uuid = sqlx::query_scalar("INSERT INTO network_proxy_credentials(household_id,person_id,device_id,label,secret_hash,binding_generation,household_kind,expires_at,origin_session_id,binding_id,device_enrollment_id) VALUES($1,$2,$3,'fixture',$4,1,'personal',NOW()+INTERVAL '1 hour',$5,$6,$7) RETURNING id")
        .bind(hid).bind(person).bind(device).bind("b".repeat(64)).bind(verified).bind(binding).bind(enrollment)
        .fetch_one(pool).await.unwrap();
    let evidence = Uuid::new_v4();
    sqlx::query("INSERT INTO network_proxy_session_evidence(session_id,household_id,credential_id,device_id,person_id,binding_generation,household_kind,command,digest,nonce,issued_at,expires_at,consumed_at,origin_session_id,binding_id,device_enrollment_id) VALUES($1,$2,$3,$4,$5,1,'personal','proxy_connect',$6,'fixture',NOW()-INTERVAL '2 hours',NOW()-INTERVAL '1 hour',NOW()-INTERVAL '90 minutes',$7,$8,$9)")
        .bind(evidence).bind(hid).bind(credential).bind(device).bind(person).bind("c".repeat(64))
        .bind(verified).bind(binding).bind(enrollment).execute(pool).await.unwrap();
    let proxy_session: Uuid = sqlx::query_scalar("INSERT INTO network_proxy_sessions(household_id,credential_id,device_id,person_id,binding_generation,household_kind,expires_at) VALUES($1,$2,$3,$4,1,'personal',NOW()+INTERVAL '1 hour') RETURNING id")
        .bind(hid).bind(credential).bind(device).bind(person).fetch_one(pool).await.unwrap();
    let approval = Uuid::new_v4();
    // Structural ledger/policy fixtures only; expired local/unknown origins do
    // not become public approval authority merely by being stored here.
    sqlx::query("INSERT INTO network_policy_approvals(household_id,id,payload,payload_sha256,approver_person_id,actor_dashboard_user_id,dashboard_session_id,origin_session_id,binding_id,binding_generation,device_enrollment_id,origin_device_id,approved_at,hard_expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,1,$10,$11,NOW()-INTERVAL '2 hours',NOW()-INTERVAL '1 hour')")
        .bind(hid).bind(approval).bind(b"structural".as_slice()).bind("d".repeat(64)).bind(person).bind(user)
        .bind(origin).bind(verified).bind(binding).bind(enrollment).bind(device).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO network_policies(household_id,revision,schema_version,body,body_sha256,source_kind,published_at,published_by) VALUES($1,1,1,$2,$3,'publish',NOW(),$4)")
        .bind(hid).bind(b"stored immutable fixture".as_slice()).bind("e".repeat(64)).bind(user).execute(pool).await.unwrap();
    Fixture {
        admin,
        user,
        hid,
        binding,
        enrollment,
        grant,
        verified,
        credential,
        evidence,
        proxy_session,
        approval,
    }
}

async fn policy_snapshot(pool: &PgPool, hid: Uuid) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT to_jsonb(p) FROM network_policies p WHERE household_id=$1 AND revision=1",
    )
    .bind(hid)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test]
async fn delete_revokes_full_closure_preserving_immutable_attribution(pool: PgPool) {
    let f = fixture(&pool).await;
    let original = policy_snapshot(&pool, f.hid).await;
    let result = change(&pool, f.admin, f.user, None).await.unwrap();
    assert_eq!(result.sessions_revoked, 2);
    assert_eq!(
        result.evidence_revoked, 1,
        "expired AND consumed evidence is included"
    );
    assert_eq!(policy_snapshot(&pool, f.hid).await, original);
    let approval: (Uuid, Vec<u8>, bool, Option<Uuid>) = sqlx::query_as("SELECT actor_dashboard_user_id,payload,revoked_at IS NOT NULL,revoked_by FROM network_policy_approvals WHERE household_id=$1 AND id=$2")
        .bind(f.hid).bind(f.approval).fetch_one(&pool).await.unwrap();
    assert_eq!(
        approval,
        (f.user, b"structural".to_vec(), true, Some(f.admin))
    );
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dashboard_users WHERE id=$1)")
            .bind(f.user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!exists);
    let mut conn = pool.acquire().await.unwrap();
    let remaining = discover(&mut conn, f.user, true).await.unwrap();
    assert!(
        remaining
            .rows
            .iter()
            .all(|r| matches!(r.kind.as_str(), "A" | "H")),
        "only the retained approval ledger and historical attribution remain"
    );
}

#[sqlx::test]
async fn late_delete_failure_rolls_back_prior_revocations_and_all_deletes(pool: PgPool) {
    let f = fixture(&pool).await;
    let before = policy_snapshot(&pool, f.hid).await;
    sqlx::raw_sql("CREATE FUNCTION fixture_reject_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture failure'; END; $$; CREATE TRIGGER fixture_reject_delete BEFORE DELETE ON dashboard_users FOR EACH ROW EXECUTE FUNCTION fixture_reject_delete();")
        .execute(&pool).await.unwrap();
    assert!(change(&pool, f.admin, f.user, None).await.is_err());
    assert_eq!(policy_snapshot(&pool, f.hid).await, before);
    let intact: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dashboard_users WHERE id=$1) AND EXISTS(SELECT 1 FROM network_principal_bindings WHERE id=$2) AND EXISTS(SELECT 1 FROM network_policy_approvals WHERE id=$3 AND revoked_at IS NULL) AND EXISTS(SELECT 1 FROM network_proxy_session_evidence WHERE session_id=$4 AND revoked_at IS NULL) AND (SELECT COUNT(*) FROM dashboard_sessions WHERE user_id=$1)=2")
        .bind(f.user).bind(f.binding).bind(f.approval).bind(f.evidence).fetch_one(&pool).await.unwrap();
    assert!(intact);
}

#[sqlx::test]
async fn role_change_invalidates_sessions_without_removing_bindings_or_grants(pool: PgPool) {
    let f = fixture(&pool).await;
    let before = policy_snapshot(&pool, f.hid).await;
    let summary = change(&pool, f.admin, f.user, Some("operator"))
        .await
        .unwrap();
    assert_eq!(summary.sessions_revoked, 2);
    let intact: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_principal_bindings WHERE id=$1) AND EXISTS(SELECT 1 FROM network_device_enrollments WHERE id=$2) AND EXISTS(SELECT 1 FROM network_enrollment_grants WHERE id=$3 AND revoked_at IS NOT NULL) AND EXISTS(SELECT 1 FROM network_verified_sessions WHERE id=$4 AND ended_at IS NOT NULL) AND EXISTS(SELECT 1 FROM network_grants WHERE household_id=$5 AND user_id=$6 AND grant_name='network_enroll')")
        .bind(f.binding).bind(f.enrollment).bind(f.grant).bind(f.verified).bind(f.hid).bind(f.user)
        .fetch_one(&pool).await.unwrap();
    assert!(intact);
    assert_eq!(policy_snapshot(&pool, f.hid).await, before);
    assert_eq!(
        role(&mut *pool.acquire().await.unwrap(), f.user)
            .await
            .unwrap()
            .as_deref(),
        Some("operator")
    );
}

#[sqlx::test]
async fn independent_session_pins_and_evidence_own_origin_are_included(pool: PgPool) {
    let f = fixture(&pool).await;
    // Independent FKs can be internally inconsistent; S alone must still
    // bring G/V/A into scope for role invalidation.
    sqlx::query("UPDATE network_enrollment_grants SET dashboard_user=$2 WHERE id=$1")
        .bind(f.grant)
        .bind(f.admin)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE network_verified_sessions SET dashboard_user=$2 WHERE id=$1")
        .bind(f.verified)
        .bind(f.admin)
        .execute(&pool)
        .await
        .unwrap();
    // Ledger actor cannot be rewritten: create a second row whose actor differs
    // but whose exact S is target-owned. This is a structural fixture only.
    let extra = Uuid::new_v4();
    sqlx::query("INSERT INTO network_policy_approvals SELECT household_id,$2,payload,payload_sha256,approver_person_id,$3,dashboard_session_id,origin_session_id,binding_id,binding_generation,device_enrollment_id,origin_device_id,approved_at,hard_expires_at,NULL,NULL FROM network_policy_approvals WHERE id=$1")
        .bind(f.approval).bind(extra).bind(f.admin).execute(&pool).await.unwrap();
    let unrelated = Uuid::new_v4();
    sqlx::query("INSERT INTO network_proxy_credentials(id,household_id,person_id,device_id,label,secret_hash,binding_generation,household_kind,expires_at) SELECT $2,household_id,person_id,device_id,'unrelated',$3,binding_generation,household_kind,expires_at FROM network_proxy_credentials WHERE id=$1")
        .bind(f.credential).bind(unrelated).bind("f".repeat(64)).execute(&pool).await.unwrap();
    sqlx::query("UPDATE network_proxy_session_evidence SET credential_id=$2 WHERE session_id=$1")
        .bind(f.evidence)
        .bind(unrelated)
        .execute(&pool)
        .await
        .unwrap();
    let summary = change(&pool, f.admin, f.user, Some("operator"))
        .await
        .unwrap();
    assert_eq!(summary.evidence_revoked, 1);
    assert_eq!(summary.approvals_revoked, 2);
    let preserved: bool =
        sqlx::query_scalar("SELECT revoked_at IS NULL FROM network_proxy_credentials WHERE id=$1")
            .bind(unrelated)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        preserved,
        "attribution/person overlap does not revoke an unrelated credential"
    );
    let ended: bool = sqlx::query_scalar(
        "SELECT ended_at IS NOT NULL FROM network_verified_sessions WHERE id=$1",
    )
    .bind(f.verified)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(ended);
}

#[sqlx::test]
async fn existing_terminal_metadata_is_never_replaced(pool: PgPool) {
    let f = fixture(&pool).await;
    sqlx::query(
        "UPDATE network_proxy_session_evidence SET revoked_at=issued_at WHERE session_id=$1",
    )
    .bind(f.evidence)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE network_proxy_sessions SET ended_at=started_at,end_reason='session_ended' WHERE id=$1")
        .bind(f.proxy_session).execute(&pool).await.unwrap();
    sqlx::query("UPDATE network_proxy_credentials SET revoked_at=created_at WHERE id=$1")
        .bind(f.credential)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE network_policy_approvals SET revoked_at=approved_at,revoked_by=$2 WHERE id=$1",
    )
    .bind(f.approval)
    .bind(f.user)
    .execute(&pool)
    .await
    .unwrap();
    let original: serde_json::Value = sqlx::query_scalar("SELECT jsonb_build_array((SELECT to_jsonb(e)-'origin_session_id'-'binding_id'-'device_enrollment_id' FROM network_proxy_session_evidence e WHERE session_id=$1),(SELECT to_jsonb(s) FROM network_proxy_sessions s WHERE id=$2),(SELECT to_jsonb(c)-'origin_session_id'-'binding_id'-'device_enrollment_id' FROM network_proxy_credentials c WHERE id=$3),(SELECT to_jsonb(a) FROM network_policy_approvals a WHERE id=$4))")
        .bind(f.evidence).bind(f.proxy_session).bind(f.credential).bind(f.approval).fetch_one(&pool).await.unwrap();
    let summary = change(&pool, f.admin, f.user, None).await.unwrap();
    assert_eq!(
        summary.approvals_revoked
            + summary.credentials_revoked
            + summary.evidence_revoked
            + summary.proxy_sessions_ended,
        0
    );
    let recovered: serde_json::Value = sqlx::query_scalar("SELECT jsonb_build_array((SELECT to_jsonb(e)-'origin_session_id'-'binding_id'-'device_enrollment_id' FROM network_proxy_session_evidence e WHERE session_id=$1),(SELECT to_jsonb(s) FROM network_proxy_sessions s WHERE id=$2),(SELECT to_jsonb(c)-'origin_session_id'-'binding_id'-'device_enrollment_id' FROM network_proxy_credentials c WHERE id=$3),(SELECT to_jsonb(a) FROM network_policy_approvals a WHERE id=$4))")
        .bind(f.evidence).bind(f.proxy_session).bind(f.credential).bind(f.approval).fetch_one(&pool).await.unwrap();
    assert_eq!(recovered, original);
}

#[sqlx::test]
async fn self_last_dashboard_and_last_network_admin_guards_are_atomic(pool: PgPool) {
    let admin = account(&pool, "admin").await;
    assert!(matches!(
        change(&pool, admin, admin, None).await,
        Err(ApiError::BadRequest(_))
    ));
    assert!(matches!(
        change(&pool, admin, admin, Some("viewer")).await,
        Err(ApiError::BadRequest(_))
    ));
    let f = fixture(&pool).await;
    sqlx::query("DELETE FROM network_grants WHERE household_id=$1 AND user_id=$2")
        .bind(f.hid)
        .bind(f.admin)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_admin')",
    )
    .bind(f.hid)
    .bind(f.user)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        matches!(change(&pool,f.admin,f.user,None).await,Err(ApiError::Conflict(message)) if message.contains("Grant another user network_admin"))
    );
    let roots: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM dashboard_sessions WHERE user_id=$1")
        .bind(f.user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(roots, 2);
}

#[sqlx::test]
async fn provisioning_is_atomic_and_never_rewrites_existing_role_or_revives_uuid(pool: PgPool) {
    let first = provision(
        &pool,
        ProvisionIdentity {
            issuer: "https://fixture.example",
            subject: "subject",
            username: "first",
            password_hash: "unusable",
            role: "admin",
            preferred_username: None,
            email: None,
            name: None,
        },
    )
    .await
    .unwrap();
    let same = provision(
        &pool,
        ProvisionIdentity {
            issuer: "https://fixture.example",
            subject: "subject",
            username: "ignored",
            password_hash: "unusable",
            role: "viewer",
            preferred_username: None,
            email: None,
            name: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(same, first);
    assert_eq!(
        role(&mut *pool.acquire().await.unwrap(), first)
            .await
            .unwrap()
            .as_deref(),
        Some("admin"),
        "existing OIDC login must not synchronize its newly mapped viewer role"
    );
    let other = account(&pool, "admin").await;
    let hid: Uuid = sqlx::query_scalar(
        "INSERT INTO network_households(name) VALUES('prior identity authority') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO network_grants(household_id,user_id,grant_name) VALUES($1,$2,'network_enroll'),($1,$3,'network_admin')")
        .bind(hid).bind(first).bind(other).execute(&pool).await.unwrap();
    let old_origin: i64 = sqlx::query_scalar("INSERT INTO dashboard_sessions(token_sha256_hex,user_id,expires_at,csrf_token) VALUES('old-provision-origin',$1,NOW()+INTERVAL '1 hour','csrf') RETURNING id")
        .bind(first).fetch_one(&pool).await.unwrap();
    change(&pool, other, first, None).await.unwrap();
    let fresh = provision(
        &pool,
        ProvisionIdentity {
            issuer: "https://fixture.example",
            subject: "subject",
            username: "first",
            password_hash: "unusable",
            role: "viewer",
            preferred_username: None,
            email: None,
            name: None,
        },
    )
    .await
    .unwrap();
    assert_ne!(fresh, first);
    let old_still_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dashboard_sessions WHERE id=$1)")
            .bind(old_origin)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!old_still_exists);
    let grants: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM network_grants WHERE user_id=$1")
        .bind(fresh)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(grants, 0);
    let actual = role(&mut *pool.acquire().await.unwrap(), fresh)
        .await
        .unwrap();
    assert_eq!(actual.as_deref(), Some("viewer"));
}

#[sqlx::test]
async fn failed_identity_link_rolls_back_new_provisioned_account(pool: PgPool) {
    sqlx::raw_sql("CREATE FUNCTION fixture_reject_identity() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture identity failure'; END; $$; CREATE TRIGGER fixture_reject_identity BEFORE INSERT ON dashboard_identities FOR EACH ROW EXECUTE FUNCTION fixture_reject_identity();")
        .execute(&pool).await.unwrap();
    let result = provision(
        &pool,
        ProvisionIdentity {
            issuer: "https://fixture.example",
            subject: "fails",
            username: "must-rollback",
            password_hash: "unusable",
            role: "admin",
            preferred_username: None,
            email: None,
            name: None,
        },
    )
    .await;
    assert!(result.is_err());
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM dashboard_users WHERE username='must-rollback'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn bootstrap_rechecks_empty_and_admin_creation_rechecks_current_actor(pool: PgPool) {
    assert!(bootstrap(&pool, "initial", "unusable").await.unwrap());
    assert!(!bootstrap(&pool, "second", "unusable").await.unwrap());
    let viewer = account(&pool, "viewer").await;
    assert!(matches!(
        create(&pool, viewer, "denied", "unusable", "admin", "").await,
        Err(ApiError::Forbidden(_))
    ));
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM dashboard_users WHERE username='denied'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn scope_bounds_refuse_instead_of_truncating_and_session_order_is_numeric() {
    let mut rows = BTreeSet::new();
    for id in 0..=MAX_SESSIONS {
        rows.insert(Coordinate {
            kind: "S".into(),
            household: None,
            id: id.to_string(),
        });
    }
    assert!(check_bounds(&rows).is_err());
    rows.clear();
    for _ in 0..=MAX_HOUSEHOLDS {
        rows.insert(Coordinate {
            kind: "H".into(),
            household: Some(Uuid::new_v4()),
            id: "scope".into(),
        });
    }
    assert!(check_bounds(&rows).is_err());
    rows.clear();
    for id in 0..=MAX_ROWS {
        rows.insert(Coordinate {
            kind: "H".into(),
            household: None,
            id: id.to_string(),
        });
    }
    assert!(check_bounds(&rows).is_err());
    let closure = Closure {
        rows: ["10", "2", "1"]
            .into_iter()
            .map(|id| Coordinate {
                kind: "S".into(),
                household: None,
                id: id.into(),
            })
            .collect(),
    };
    assert_eq!(closure.sessions().unwrap(), vec![1, 2, 10]);
}

// These additional cases remain unrun source. The returned trace records each
// successful static FOR UPDATE selection; it is not independent pg_locks proof.
async fn locked_fixture(conn: &mut PgConnection, user: Uuid) -> LockedClosure {
    let closure = discover(conn, user, true).await.unwrap();
    for hid in closure.households() {
        sqlx::query("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
            .bind(hid)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    }
    sqlx::query("SELECT id FROM dashboard_users WHERE id=$1 FOR UPDATE")
        .bind(user)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    prelock_sessions(conn, user).await.unwrap();
    assert_eq!(discover(conn, user, true).await.unwrap(), closure);
    let transaction = sqlx::query_scalar("SELECT txid_current()")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    LockedClosure {
        transaction,
        user,
        closure,
    }
}

#[sqlx::test]
async fn attribution_only_principal_stays_live_and_prelock_trace_is_ordered(pool: PgPool) {
    let f = fixture(&pool).await;
    sqlx::query("INSERT INTO network_dns_refresh_request(household_id,source_id,refresh_seq,config_version,expires_at,requested_by) VALUES($1,'non_uuid-source_1',1,1,NOW()+INTERVAL '1 hour',$2)")
        .bind(f.hid).bind(f.user).execute(&pool).await.unwrap();
    let other = account(&pool, "viewer").await;
    let (person,): (Uuid,) =
        sqlx::query_as("SELECT person_id FROM network_proxy_credentials WHERE id=$1")
            .bind(f.credential)
            .fetch_one(&pool)
            .await
            .unwrap();
    let device: Uuid = sqlx::query_scalar("INSERT INTO network_devices(household_id,canonical_key,label) VALUES($1,$2,'other principal') RETURNING id")
        .bind(f.hid).bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
    let binding: Uuid = sqlx::query_scalar("INSERT INTO network_principal_bindings(household_id,dashboard_user,person_id,created_by) VALUES($1,$2,$3,$4) RETURNING id")
        .bind(f.hid).bind(other).bind(person).bind(f.user).fetch_one(&pool).await.unwrap();
    let enrollment: Uuid = sqlx::query_scalar("INSERT INTO network_device_enrollments(household_id,binding_id,device_id,generation,authorized_by) VALUES($1,$2,$3,1,$4) RETURNING id")
        .bind(f.hid).bind(binding).bind(device).bind(f.user).fetch_one(&pool).await.unwrap();
    let origin: i64 = sqlx::query_scalar("INSERT INTO dashboard_sessions(token_sha256_hex,user_id,expires_at,csrf_token,authentication_method,oidc_issuer,oidc_subject,authenticated_at) VALUES('other-live-origin',$1,NOW()+INTERVAL '1 hour','csrf','oidc','https://fixture.example','other',NOW()) RETURNING id")
        .bind(other).fetch_one(&pool).await.unwrap();
    let verified: Uuid = sqlx::query_scalar("INSERT INTO network_verified_sessions(household_id,binding_id,device_id,dashboard_user,person_id,generation,purpose,verification_method,expires_at,dashboard_session_id) VALUES($1,$2,$3,$4,$5,1,'proxy_setup','oidc_session',NOW()+INTERVAL '1 hour',$6) RETURNING id")
        .bind(f.hid).bind(binding).bind(device).bind(other).bind(person).bind(origin).fetch_one(&pool).await.unwrap();
    let credential: Uuid = sqlx::query_scalar("INSERT INTO network_proxy_credentials(household_id,person_id,device_id,label,secret_hash,binding_generation,household_kind,expires_at,origin_session_id,binding_id,device_enrollment_id,issued_by) VALUES($1,$2,$3,'attribution only',$4,1,'personal',NOW()+INTERVAL '1 hour',$5,$6,$7,$8) RETURNING id")
        .bind(f.hid).bind(person).bind(device).bind("9".repeat(64)).bind(verified).bind(binding).bind(enrollment).bind(f.user)
        .fetch_one(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    enter(&mut tx).await.unwrap();
    let locked = locked_fixture(&mut tx, f.user).await;
    assert!(!locked.closure.ids("B").unwrap().contains(&(f.hid, binding)));
    assert!(!locked
        .closure
        .ids("C")
        .unwrap()
        .contains(&(f.hid, credential)));
    let trace = prelock_downstream(&mut tx, &locked).await.unwrap();
    let expected: Vec<_> = downstream_plan(&locked.closure, f.user)
        .unwrap()
        .into_keys()
        .collect();
    assert_eq!(trace, expected);
    assert!(
        trace.windows(2).all(|pair| pair[0] < pair[1]),
        "strict order and deduplication"
    );
    assert!(trace.contains(&LockKey {
        table: LockTable::Bindings,
        household: f.hid,
        key: binding.to_string()
    }));
    assert!(trace.contains(&LockKey {
        table: LockTable::ProxyCredentials,
        household: f.hid,
        key: credential.to_string()
    }));
    assert!(trace.contains(&LockKey {
        table: LockTable::DnsRefresh,
        household: f.hid,
        key: "non_uuid-source_1".into()
    }));
    tx.rollback().await.unwrap();
    change(&pool, f.admin, f.user, None).await.unwrap();
    let preserved: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_principal_bindings WHERE id=$1 AND dashboard_user=$2 AND active AND created_by IS NULL) AND EXISTS(SELECT 1 FROM network_device_enrollments WHERE id=$3 AND status='authorized' AND authorized_by IS NULL) AND EXISTS(SELECT 1 FROM network_proxy_credentials WHERE id=$4 AND revoked_at IS NULL AND issued_by IS NULL AND binding_id=$1 AND device_enrollment_id=$3 AND origin_session_id=$5)")
        .bind(binding).bind(other).bind(enrollment).bind(credential).bind(verified).fetch_one(&pool).await.unwrap();
    assert!(
        preserved,
        "creator/issuer removal must not revoke another principal"
    );
    let refresh_preserved:bool=sqlx::query_scalar("SELECT requested_by IS NULL AND refresh_seq=1 FROM network_dns_refresh_request WHERE household_id=$1 AND source_id='non_uuid-source_1'")
        .bind(f.hid).fetch_one(&pool).await.unwrap();
    assert!(refresh_preserved);
    let mut tx = pool.begin().await.unwrap();
    assert!(super::super::sessions::live_oidc_origin_on_conn(
        &mut tx,
        origin,
        other,
        chrono::Utc::now()
    )
    .await
    .unwrap()
    .is_some());
    tx.rollback().await.unwrap();
    // Stored authority/origin survival, not a full proxy delivery proof.
}

#[test]
fn closed_attribution_matcher_covers_every_mutable_table_and_skips_history() {
    let hid = Uuid::new_v4();
    let user = Uuid::new_v4();
    let id = Uuid::new_v4();
    let tables = [
        "network_household_agents",
        "network_gateways",
        "network_gateway_credentials",
        "network_gateway_desired_policy",
        "network_principal_bindings",
        "network_device_enrollments",
        "network_proxy_credentials",
        "network_dns_management_config",
        "network_dns_refresh_request",
        "network_dns_cache_clear_request",
        "network_controller_connections",
        "network_controller_plans",
        "network_proxy_runtime_desired",
    ];
    let mut rows: BTreeSet<_> = tables
        .into_iter()
        .map(|table| Coordinate {
            kind: "H".into(),
            household: Some(hid),
            id: format!("{table}:{id}"),
        })
        .collect();
    rows.insert(Coordinate {
        kind: "H".into(),
        household: Some(hid),
        id: format!("network_grants:{user}:network_events"),
    });
    for table in [
        "network_households",
        "network_policies",
        "network_policy_approvals",
    ] {
        rows.insert(Coordinate {
            kind: "H".into(),
            household: Some(hid),
            id: format!("{table}:{id}"),
        });
    }
    rows.insert(Coordinate {
        kind: "C".into(),
        household: Some(hid),
        id: id.to_string(),
    });
    let plan = downstream_plan(&Closure { rows }, user).unwrap();
    assert_eq!(
        plan.len(),
        14,
        "all 14 mutable attribution tables, with authority duplicate merged"
    );
    assert!(plan.values().all(|attribution| *attribution));
}

#[sqlx::test]
async fn captured_attribution_retarget_and_missing_row_fail_closed(pool: PgPool) {
    let f = fixture(&pool).await;
    sqlx::query("UPDATE network_proxy_credentials SET issued_by=$2 WHERE id=$1")
        .bind(f.credential)
        .bind(f.user)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    enter(&mut tx).await.unwrap();
    let locked = locked_fixture(&mut tx, f.user).await;
    // Sequential test-local snapshot invalidation, not a concurrent reproduction.
    sqlx::query("UPDATE network_proxy_credentials SET issued_by=NULL WHERE id=$1")
        .bind(f.credential)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        prelock_downstream(&mut tx, &locked).await,
        Err(ApiError::Conflict(_))
    ));
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    enter(&mut tx).await.unwrap();
    let locked = locked_fixture(&mut tx, f.user).await;
    sqlx::query("DELETE FROM network_proxy_session_evidence WHERE session_id=$1")
        .bind(f.evidence)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        prelock_downstream(&mut tx, &locked).await,
        Err(ApiError::Conflict(_))
    ));
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn sql_session_bound_and_snapshot_expansion_refuse_before_mutation(pool: PgPool) {
    let f = fixture(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    enter(&mut tx).await.unwrap();
    let locked = locked_fixture(&mut tx, f.user).await;
    sqlx::query(
        "INSERT INTO network_households(name,created_by) VALUES('sequential expansion fixture',$1)",
    )
    .bind(f.user)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        mutate(&mut tx, &locked, f.admin, None).await,
        Err(ApiError::Conflict(_))
    ));
    let untouched: bool =
        sqlx::query_scalar("SELECT revoked_at IS NULL FROM network_policy_approvals WHERE id=$1")
            .bind(f.approval)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(untouched);
    tx.rollback().await.unwrap();
    sqlx::query("INSERT INTO dashboard_sessions(token_sha256_hex,user_id,expires_at,csrf_token) SELECT 'session-bound-'||g::text,$1,NOW()+INTERVAL '1 hour','csrf' FROM generate_series(1,4097) g")
        .bind(f.user).execute(&pool).await.unwrap();
    assert!(matches!(
        change(&pool, f.admin, f.user, None).await,
        Err(ApiError::Conflict(_))
    ));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM dashboard_sessions WHERE user_id=$1")
        .bind(f.user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        count, 4099,
        "SQL bound refuses; it never deletes a truncated prefix"
    );
}

#[sqlx::test]
async fn sql_total_coordinate_bound_refuses_large_ledger_without_truncation(pool: PgPool) {
    let f = fixture(&pool).await;
    sqlx::query("INSERT INTO network_policy_approvals SELECT household_id,gen_random_uuid(),payload,payload_sha256,approver_person_id,actor_dashboard_user_id,dashboard_session_id,origin_session_id,binding_id,binding_generation,device_enrollment_id,origin_device_id,approved_at,hard_expires_at,NULL,NULL FROM network_policy_approvals CROSS JOIN generate_series(1,16385) WHERE id=$1")
        .bind(f.approval).execute(&pool).await.unwrap();
    assert!(matches!(
        change(&pool, f.admin, f.user, None).await,
        Err(ApiError::Conflict(_))
    ));
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM network_policy_approvals WHERE actor_dashboard_user_id=$1 AND revoked_at IS NULL")
        .bind(f.user).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 16386);
}

#[sqlx::test]
async fn binding_enrollment_verified_only_edges_ignore_actor_and_dashboard_pin(pool: PgPool) {
    let f = fixture(&pool).await;
    // Each added ledger/evidence edge has no target actor or target S. UUIDs
    // without FKs in the ledger are structural coordinates, not identity proof.
    let unrelated = Uuid::new_v4();
    sqlx::query("INSERT INTO network_proxy_credentials(id,household_id,person_id,device_id,label,secret_hash,binding_generation,household_kind,expires_at) SELECT $2,household_id,person_id,device_id,'independent credential',$3,binding_generation,household_kind,expires_at FROM network_proxy_credentials WHERE id=$1")
        .bind(f.credential).bind(unrelated).bind("8".repeat(64)).execute(&pool).await.unwrap();
    for edge in 0..3 {
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let b = if edge == 0 { f.binding } else { other };
        let e = if edge == 1 { f.enrollment } else { other };
        let v = if edge == 2 { f.verified } else { other };
        sqlx::query("INSERT INTO network_policy_approvals SELECT household_id,$2,payload,payload_sha256,approver_person_id,$3,9223372036854775806,$4,$5,binding_generation,$6,origin_device_id,approved_at,hard_expires_at,NULL,NULL FROM network_policy_approvals WHERE id=$1")
            .bind(f.approval).bind(id).bind(f.admin).bind(v).bind(b).bind(e).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO network_proxy_session_evidence(session_id,household_id,credential_id,device_id,person_id,binding_generation,household_kind,command,digest,nonce,issued_at,expires_at,revoked_at,consumed_at,origin_session_id,binding_id,device_enrollment_id) SELECT $2,household_id,$3,device_id,person_id,binding_generation,household_kind,command,$4,$5,issued_at,expires_at,NULL,consumed_at,$6,$7,$8 FROM network_proxy_session_evidence WHERE session_id=$1")
            .bind(f.evidence).bind(Uuid::new_v4()).bind(unrelated).bind(format!("{edge:064x}"))
            .bind(Uuid::new_v4().to_string()).bind((edge==2).then_some(f.verified))
            .bind((edge==0).then_some(f.binding)).bind((edge==1).then_some(f.enrollment))
            .execute(&pool).await.unwrap();
    }
    let summary = change(&pool, f.admin, f.user, None).await.unwrap();
    assert_eq!(
        summary.approvals_revoked, 4,
        "actor/S-independent B-only, E-only, V-only ledger edges"
    );
    assert_eq!(
        summary.evidence_revoked, 4,
        "C-independent B-only, E-only, V-only evidence edges"
    );
    let untouched: bool =
        sqlx::query_scalar("SELECT revoked_at IS NULL FROM network_proxy_credentials WHERE id=$1")
            .bind(unrelated)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(untouched);
}

#[sqlx::test]
async fn sql_household_bound_refuses_attribution_scope_without_deleting_user(pool: PgPool) {
    let f = fixture(&pool).await;
    sqlx::query("INSERT INTO network_households(name,created_by) SELECT 'household-bound-'||g::text,$1 FROM generate_series(1,129) g")
        .bind(f.user).execute(&pool).await.unwrap();
    assert!(matches!(
        change(&pool, f.admin, f.user, None).await,
        Err(ApiError::Conflict(_))
    ));
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM network_households WHERE created_by=$1")
            .bind(f.user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 130);
}

// Slice1 additions below are SOURCE ONLY. Alert user edges are authority
// coordinates; they must never enter the historical-attribution H matcher.
#[test]
fn alert_recipient_approver_coordinates_merge_locks_without_attribution() {
    let hid = Uuid::new_v4();
    let user = Uuid::new_v4();
    let binding = Uuid::new_v4();
    let job = Uuid::new_v4();
    let rows = [("R", binding), ("D", binding), ("O", job)]
        .into_iter()
        .map(|(kind, id)| Coordinate {
            kind: kind.into(),
            household: Some(hid),
            id: id.to_string(),
        })
        .collect();
    let plan = downstream_plan(&Closure { rows }, user).unwrap();
    let keys: Vec<_> = plan.keys().collect();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0].table, LockTable::AlertBindings);
    assert_eq!(keys[0].key, binding.to_string());
    assert_eq!(keys[1].table, LockTable::AlertOutbox);
    assert_eq!(keys[1].key, job.to_string());
    assert!(plan.values().all(|attribution| !*attribution));
    let invented = Closure {
        rows: [Coordinate {
            kind: "H".into(),
            household: Some(hid),
            id: format!("network_alert_bindings:{binding}"),
        }]
        .into_iter()
        .collect(),
    };
    assert!(
        downstream_plan(&invented, user).is_err(),
        "alert bindings have no actor-attribution shortcut"
    );
}

async fn alert_coordinate_fixture(pool: &PgPool) -> (Uuid, Uuid, Uuid, Uuid, Uuid) {
    let admin = account(pool, "admin").await;
    let user = account(pool, "admin").await;
    let hid:Uuid=sqlx::query_scalar("INSERT INTO network_households(name,created_by) VALUES('owned closure alert',$1) RETURNING id")
        .bind(admin).fetch_one(pool).await.unwrap();
    let binding = Uuid::new_v4();
    let job = Uuid::new_v4();
    // Structural closure fixture, not public destination-approval authority.
    sqlx::query("INSERT INTO network_alert_bindings(household_id,id,recipient_user_id,kind,provider_id,approved_by,enabled) VALUES($1,$2,$3,'global_provider','email',$3,false)")
        .bind(hid).bind(binding).bind(user).execute(pool).await.unwrap();
    sqlx::query("WITH admitted AS (INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until) VALUES($1,'dns','00000000-0000-0000-0000-000000000000',$3,repeat('a',64),NOW(),NOW()+INTERVAL '2592060 seconds') RETURNING event_id), history AS (INSERT INTO network_alert_history(household_id,id,rule_id,rule_revision,source,source_gateway,event_id,gateway_id,observed_at,received_at,matched_at,expires_at,payload) SELECT $1,$4,$5,1,'dns','00000000-0000-0000-0000-000000000000',event_id,$6,NOW(),NOW(),NOW(),NOW()+INTERVAL '1 hour','{}'::jsonb FROM admitted RETURNING id) INSERT INTO network_alert_outbox(household_id,id,history_id,binding_id,state,attempts,available_at,expires_at,last_error_code) SELECT $1,$7,id,$2,'terminal',8,NOW(),NOW()+INTERVAL '1 hour','attempt_limit' FROM history")
        .bind(hid).bind(binding).bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(job)
        .execute(pool).await.unwrap();
    (admin, user, hid, binding, job)
}

#[sqlx::test]
async fn alert_disabled_both_edges_and_terminal_job_are_in_frozen_prelock_plan(pool: PgPool) {
    let (_admin, user, hid, binding, job) = alert_coordinate_fixture(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    enter(&mut tx).await.unwrap();
    let locked = locked_fixture(&mut tx, user).await;
    assert_eq!(
        locked.closure.households(),
        [hid].into_iter().collect::<BTreeSet<_>>()
    );
    for (kind, id) in [("R", binding), ("D", binding), ("O", job)] {
        assert!(locked.closure.rows.contains(&Coordinate {
            kind: kind.into(),
            household: Some(hid),
            id: id.to_string()
        }));
    }
    let trace = prelock_downstream(&mut tx, &locked).await.unwrap();
    assert_eq!(
        trace
            .iter()
            .filter(|key| key.table == LockTable::AlertBindings)
            .count(),
        1
    );
    let binding_at = trace
        .iter()
        .position(|key| key.table == LockTable::AlertBindings)
        .unwrap();
    let job_at = trace
        .iter()
        .position(|key| key.table == LockTable::AlertOutbox)
        .unwrap();
    assert!(binding_at < job_at);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM network_alert_outbox WHERE household_id=$1 AND id=$2",
    )
    .bind(hid)
    .bind(job)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(state, "terminal");
}

#[sqlx::test]
async fn alert_captured_coordinate_removal_fails_closed_before_mutation(pool: PgPool) {
    let (admin, user, hid, binding, job) = alert_coordinate_fixture(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    enter(&mut tx).await.unwrap();
    let locked = locked_fixture(&mut tx, user).await;
    // Sequential fixture mutation removes D while R/O remain; an OR prelock
    // alone must not mask the changed final closure. No new user lock or wait.
    sqlx::query("UPDATE network_alert_bindings SET kind='user_push',provider_id='web_push',approved_by=NULL WHERE household_id=$1 AND id=$2")
        .bind(hid).bind(binding).execute(&mut *tx).await.unwrap();
    assert!(matches!(
        mutate(&mut tx, &locked, admin, Some("viewer")).await,
        Err(ApiError::Conflict(_))
    ));
    let state: String = sqlx::query_scalar(
        "SELECT state FROM network_alert_outbox WHERE household_id=$1 AND id=$2",
    )
    .bind(hid)
    .bind(job)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(state, "terminal");
    tx.rollback().await.unwrap();
}
