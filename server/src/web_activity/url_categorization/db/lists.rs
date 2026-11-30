//! UT1 list releases: importing a downloaded release and the admin status counts.

use std::collections::HashMap;

use anyhow::Result;
use sqlx::PgPool;

/// Apply a fully validated anonymous spool atomically. Failed/cancelled SQL
/// leaves both the prior entries and their active release unchanged.
pub(in crate::web_activity::url_categorization) async fn activate_release(
    pool: &PgPool,
    sha256: &str,
    prepared: super::super::archive::Prepared,
    expected: &super::settings::Settings,
) -> Result<()> {
    use anyhow::ensure;
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout='180s'")
        .execute(&mut *tx)
        .await?;
    // All catalog writers take this singleton before their semantic row locks.
    sqlx::query("SELECT id FROM network_alert_catalog_generation WHERE id=1 FOR UPDATE")
        .fetch_one(&mut *tx)
        .await?;
    let actual: (bool, bool, String) = sqlx::query_as(
        "SELECT enabled,auto_update,source_url FROM url_categorization_settings WHERE id=1 FOR UPDATE")
        .fetch_one(&mut *tx).await?;
    ensure!(
        actual
            == (
                expected.enabled,
                expected.auto_update,
                expected.source_url.clone()
            ),
        "category settings changed during preparation"
    );
    let release_id: i64 = sqlx::query_scalar(
        "INSERT INTO url_categorization_release(version,sha256,active) VALUES('sha256',$1,false) RETURNING id")
        .bind(sha256).fetch_one(&mut *tx).await?;
    sqlx::query("UPDATE url_categorization_release SET active=false WHERE active=true")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM url_category_domain_entries")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM url_category_url_entries")
        .execute(&mut *tx)
        .await?;
    let mut ids: HashMap<String, i64> = HashMap::new();
    let mut rows: Vec<(i64, String)> = Vec::with_capacity(2000);
    let mut prior_kind = 'd';
    let mut input = BufReader::new(tokio::fs::File::from_std(prepared.file)).lines();
    let mut count = 0u64;
    while let Some(line) = input.next_line().await? {
        // The spool is an anonymous private file produced only by the bounded
        // parser; there is no external path or concurrent writer to reopen.
        let mut fields = line.splitn(3, '\t');
        let kind = fields.next().unwrap_or("");
        let key = fields.next().unwrap_or("");
        let value = fields.next().unwrap_or("");
        ensure!(
            matches!(kind, "d" | "u") && !key.is_empty() && !value.is_empty(),
            "invalid category spool"
        );
        let kind = kind.chars().next().unwrap();
        if !rows.is_empty() && kind != prior_kind {
            insert_chunk(&mut tx, prior_kind, &rows).await?;
            rows.clear();
        }
        prior_kind = kind;
        let id = if let Some(id) = ids.get(key) {
            *id
        } else {
            let id: i64 = sqlx::query_scalar("INSERT INTO url_categories(key,enabled) VALUES($1,true) ON CONFLICT(key) DO UPDATE SET key=EXCLUDED.key RETURNING id")
                .bind(key).fetch_one(&mut *tx).await?;
            ids.insert(key.to_owned(), id);
            id
        };
        rows.push((id, value.to_owned()));
        count += 1;
        if rows.len() == 2000 {
            insert_chunk(&mut tx, kind, &rows).await?;
            rows.clear();
        }
    }
    if !rows.is_empty() {
        insert_chunk(&mut tx, prior_kind, &rows).await?;
    }
    ensure!(
        count == prepared.records && count > 0,
        "incomplete category spool"
    );
    sqlx::query("UPDATE url_categorization_release SET active=true WHERE id=$1")
        .bind(release_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE url_categorization_settings SET last_update_at=clock_timestamp(),last_update_error=NULL WHERE id=1")
        .execute(&mut *tx).await?;
    // Metadata has no event FK; retained observations carry their own immutable
    // classifier version. Keep the active release and 31 prior audit records.
    sqlx::query("DELETE FROM url_categorization_release WHERE NOT active AND id NOT IN (SELECT id FROM url_categorization_release ORDER BY id DESC LIMIT 32)")
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn insert_chunk(
    conn: &mut sqlx::PgConnection,
    kind: char,
    rows: &[(i64, String)],
) -> Result<()> {
    let statement = match kind {
        'd' => "INSERT INTO url_category_domain_entries(category_id,domain) ",
        'u' => "INSERT INTO url_category_url_entries(category_id,url_prefix) ",
        _ => anyhow::bail!("invalid category spool kind"),
    };
    let mut query = sqlx::QueryBuilder::new(statement);
    query.push_values(rows, |mut row, (id, value)| {
        row.push_bind(id).push_bind(value);
    });
    query.push(" ON CONFLICT DO NOTHING");
    query.build().execute(conn).await?;
    Ok(())
}

pub async fn active_release_sha(pool: &PgPool) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!(
        "SELECT sha256 FROM url_categorization_release WHERE active = true ORDER BY id DESC LIMIT 1"
    )
    .fetch_optional(pool)
    .await?)
}

pub async fn count_categories(pool: &PgPool) -> Result<i64> {
    Ok(
        sqlx::query_scalar!(r#"SELECT COUNT(*)::bigint AS "count!" FROM url_categories"#)
            .fetch_one(pool)
            .await?,
    )
}

pub async fn count_domain_entries(pool: &PgPool) -> Result<i64> {
    Ok(sqlx::query_scalar!(
        r#"SELECT COUNT(*)::bigint AS "count!" FROM url_category_domain_entries"#
    )
    .fetch_one(pool)
    .await?)
}

pub async fn count_url_entries(pool: &PgPool) -> Result<i64> {
    Ok(
        sqlx::query_scalar!(r#"SELECT COUNT(*)::bigint AS "count!" FROM url_category_url_entries"#)
            .fetch_one(pool)
            .await?,
    )
}
