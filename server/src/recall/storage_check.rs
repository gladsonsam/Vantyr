//! Startup check that the picture folder is the one the database's pictures were written to.

use std::path::Path;

use anyhow::Result;
use sqlx::PgPool;

use super::blob_store::blob_path;

/// Reads keep working without the files (each picture answers `picture_missing`), so a folder
/// that does not survive an update goes unnoticed unless the server says so.
pub async fn report_missing_pictures(pool: &PgPool, folder: &Path) {
    match recent_pictures_missing(pool, folder).await {
        Ok(false) => {}
        Ok(true) => tracing::error!(
            folder = %folder.display(),
            "Recall lists recent pictures, but none of their files are in SCREEN_HISTORY_DIR. \
             It must point to persistent storage, such as a mounted volume: a folder inside the \
             container is emptied whenever the container is replaced. The list is kept, so the \
             pictures return if the original folder is mounted again."
        ),
        Err(error) => tracing::warn!(%error, "Could not check the Recall picture folder"),
    }
}

/// True when the newest pictures of every device from the last week are all gone.
async fn recent_pictures_missing(pool: &PgPool, folder: &Path) -> Result<bool> {
    let newest = sqlx::query!(
        r#"
        SELECT a.id AS agent_id, f.blob_ref AS "blob_ref!"
        FROM agents a
        CROSS JOIN LATERAL (
            SELECT blob_ref FROM screen_frames
            WHERE agent_id = a.id AND captured_at > NOW() - INTERVAL '7 days'
            ORDER BY captured_at DESC LIMIT 3
        ) f
        "#
    )
    .fetch_all(pool)
    .await?;
    let mut missing = false;
    for row in newest {
        let Some(path) = blob_path(folder, row.agent_id, &row.blob_ref) else {
            continue;
        };
        if tokio::fs::try_exists(path).await? {
            return Ok(false);
        }
        missing = true;
    }
    Ok(missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[sqlx::test]
    async fn an_emptied_picture_folder_is_noticed_and_rows_are_kept(db: PgPool) {
        let (s, agent, _) = crate::test_support::state(db).await.unwrap();
        let folder = &s.settings.screen_history_dir;
        std::fs::create_dir_all(folder).unwrap();
        assert!(!recent_pictures_missing(&s.db, folder).await.unwrap());

        let day = chrono::Utc::now().format("%Y%m%d");
        let references: Vec<_> = (0..2)
            .map(|_| format!("{agent}/{day}/{}.jpg", Uuid::new_v4()))
            .collect();
        for reference in &references {
            sqlx::query("INSERT INTO screen_frames(agent_id,captured_at,monitor,w,h,phash,blob_ref) VALUES ($1,NOW(),0,10,10,0,$2)")
                .bind(agent)
                .bind(reference)
                .execute(&s.db)
                .await
                .unwrap();
        }
        assert!(recent_pictures_missing(&s.db, folder).await.unwrap());

        let kept = folder.join(&references[0]);
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, b"jpeg").unwrap();
        assert!(!recent_pictures_missing(&s.db, folder).await.unwrap());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM screen_frames")
            .fetch_one(&s.db)
            .await
            .unwrap();
        assert_eq!(rows, 2);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
