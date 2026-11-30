//! Bounded latest guest access. Configuration plans/operations are not a login
//! history. Callers always lock Home -> controller -> access row.
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;
#[derive(FromRow)]
pub(super) struct Row {
    pub household_id: Uuid,
    pub connection_id: Uuid,
    pub device_id: Uuid,
    pub network_id: String,
    pub wifi_id: String,
    pub review_id: Uuid,
    pub revision: i64,
    pub controller_revision: i64,
    pub member_id: Uuid,
    pub member_revision: i64,
    pub assignment_id: Uuid,
    pub device_label: String,
    pub authority_close: bool,
    pub plan: Value,
    pub review_expires_at: DateTime<Utc>,
    pub applied_once: bool,
    pub auto_close_attempted: bool,
    pub closed_at: Option<DateTime<Utc>>,
    pub operation_id: Option<Uuid>,
    pub request_id: Option<Uuid>,
    pub request_sha256: Option<String>,
    pub kind: Option<String>,
    pub state: String,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub reason_code: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
pub(super) async fn lock(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<Row>> {
    sqlx::query_as("SELECT * FROM network_family_wifi_access WHERE household_id=$1 AND connection_id=$2 AND review_id=$3 FOR UPDATE")
        .bind(hid).bind(cid).bind(id).fetch_optional(conn).await
}
pub(super) async fn authority_current(conn: &mut PgConnection, row: &Row) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_family_device_assignments a JOIN network_households h ON h.id=a.household_id WHERE a.household_id=$1 AND a.member_id=$2 AND a.member_revision=$3 AND a.assignment_id=$4 AND a.device_id=$5 AND h.family_portal_enabled AND h.phone_network_scope IS NOT NULL)")
        .bind(row.household_id).bind(row.member_id).bind(row.member_revision).bind(row.assignment_id).bind(row.device_id).fetch_one(conn).await
}
pub(super) async fn unrecovered(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_family_wifi_access WHERE household_id=$1 AND connection_id=$2 AND applied_once AND closed_at IS NULL)")
        .bind(hid).bind(cid).fetch_one(conn).await
}
pub(super) async fn running(conn: &mut PgConnection, hid: Uuid, cid: Uuid) -> sqlx::Result<bool> {
    // Even an expired write lease needs classification before a different
    // controller change can discard the recovery context.
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_family_wifi_access WHERE household_id=$1 AND connection_id=$2 AND state='running')")
        .bind(hid).bind(cid).fetch_one(conn).await
}
