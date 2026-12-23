use super::*;
use crate::recall::db;
use crate::test_support::recall::fixture;
use chrono::{TimeZone, Utc};

async fn request(s: Arc<AppState>, id: Uuid, frame: i64) -> Response {
    request_width(s, id, frame, None).await
}
async fn request_width(s: Arc<AppState>, id: Uuid, frame: i64, width: Option<u32>) -> Response {
    history_blob(
        Path((id, frame)),
        Query(BlobQuery { w: width }),
        State(s),
        RequireOperator(crate::test_support::admin()),
        HeaderMap::new(),
        ConnectInfo("127.0.0.1:1234".parse().unwrap()),
    )
    .await
}
async fn add(s: &AppState, id: Uuid, reference: &str) -> i64 {
    db::frames::insert_screen_frame(
        &s.db,
        id,
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        0,
        10,
        10,
        0,
        reference,
        None,
        None,
        None,
        &crate::recall::context::Metadata::default(),
    )
    .await
    .unwrap()
    .unwrap()
}
async fn present(s: &AppState, id: Uuid, frame: i64) -> bool {
    db::frames::screen_frame_blob_ref(&s.db, id, frame)
        .await
        .unwrap()
        .is_some()
}

#[sqlx::test(migrations = false)]
async fn reads_never_delete_rows_even_when_the_picture_file_is_missing(db: sqlx::PgPool) {
    let (s, id, _, _) = fixture(db).await;
    let reference = format!("{id}/20260101/{}.jpg", Uuid::new_v4());
    let frame = add(&s, id, &reference).await;
    assert!(!s.settings.screen_history_dir.exists());
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(
        present(&s, id, frame).await,
        "unavailable root must not erase retained rows"
    );
    let path = s.settings.screen_history_dir.join(&reference);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::create_dir(&path).unwrap(); // deterministic non-missing filesystem error
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(present(&s, id, frame).await);
    std::fs::remove_dir(&path).unwrap();
    let jpeg = b"\xff\xd8original-jpeg\xff\xd9";
    std::fs::write(&path, jpeg).unwrap();
    let response = request(s.clone(), id, frame).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .as_ref(),
        jpeg
    );
    assert!(present(&s, id, frame).await);
    std::fs::remove_file(&path).unwrap();
    for width in [None, Some(160)] {
        let response = request_width(s.clone(), id, frame, width).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "picture_missing");
        assert!(present(&s, id, frame).await);
    }
    std::fs::write(&path, jpeg).unwrap();
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::OK,
        "the picture is back as soon as its file is"
    );
    // The row lookup is still strictly scoped to the requested device.
    let another = add(&s, id, &reference).await;
    assert_eq!(
        request(s.clone(), Uuid::new_v4(), another).await.status(),
        StatusCode::NOT_FOUND
    );
    assert!(present(&s, id, another).await);
    std::fs::remove_dir_all(&s.settings.screen_history_dir).unwrap();
}

#[cfg(unix)]
#[sqlx::test(migrations = false)]
async fn traversal_and_symlinks_never_read_or_delete_external_files_or_rows(db: sqlx::PgPool) {
    use std::os::unix::fs::symlink;
    let (s, id, _, _) = fixture(db).await;
    let outside = std::env::temp_dir().join(format!("vantyr-external-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("private.jpg"), b"private").unwrap();
    std::fs::create_dir_all(&s.settings.screen_history_dir).unwrap();
    let invalid = format!("{id}/20260101/../../private.jpg");
    let frame = add(&s, id, &invalid).await;
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert!(present(&s, id, frame).await);
    let reference = format!("{id}/20260101/{}.jpg", Uuid::new_v4());
    let frame = add(&s, id, &reference).await;
    let agent_dir = s.settings.screen_history_dir.join(id.to_string());
    symlink(&outside, &agent_dir).unwrap();
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(present(&s, id, frame).await);
    std::fs::remove_file(&agent_dir).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    let day = agent_dir.join("20260101");
    symlink(&outside, &day).unwrap();
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(present(&s, id, frame).await);
    std::fs::remove_file(&day).unwrap();
    std::fs::create_dir_all(&day).unwrap();
    let path = s.settings.screen_history_dir.join(&reference);
    symlink(outside.join("private.jpg"), &path).unwrap();
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(present(&s, id, frame).await);
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, b"original").unwrap();
    let cache = day.join("thumb-160");
    symlink(&outside, &cache).unwrap();
    let response = request_width(s.clone(), id, frame, Some(160)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .as_ref(),
        b"original"
    );
    assert_eq!(
        std::fs::read_dir(&outside).unwrap().count(),
        1,
        "unsafe cache directory must receive no new files"
    );
    std::fs::remove_file(&cache).unwrap();
    std::fs::create_dir(&cache).unwrap();
    let cache_file = cache.join(path.file_name().unwrap());
    symlink(outside.join("private.jpg"), &cache_file).unwrap();
    let response = request_width(s.clone(), id, frame, Some(160)).await;
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .as_ref(),
        b"original"
    );
    assert_eq!(
        std::fs::read(outside.join("private.jpg")).unwrap(),
        b"private"
    );
    std::fs::remove_dir_all(&s.settings.screen_history_dir).unwrap();
    std::fs::remove_dir_all(outside).unwrap();
}

#[test]
fn generated_blob_path_rejects_absolute_wrong_device_invalid_dates_and_extra_components() {
    let id = Uuid::new_v4();
    let filename = format!("{}.jpg", Uuid::new_v4());
    let root = std::path::Path::new("/temporary/fixture");
    assert!(
        crate::recall::blob_store::blob_path(root, id, &format!("{id}/20260101/{filename}"))
            .is_some()
    );
    for value in [
        format!("/{id}/20260101/{filename}"),
        format!("{id}/20260230/{filename}"),
        format!("{id}//20260101/{filename}"),
        format!("{}/20260101/{filename}", Uuid::new_v4()),
        format!("{id}/20260101/{filename}/extra"),
        format!("{id}/20260101/arbitrary.jpg"),
    ] {
        assert!(
            crate::recall::blob_store::blob_path(root, id, &value).is_none(),
            "{value}"
        );
    }
}

#[test]
fn unavailable_root_is_not_a_missing_frame() {
    let id = Uuid::new_v4();
    let reference = format!("{id}/20260101/{}.jpg", Uuid::new_v4());
    let root = std::env::temp_dir().join(format!("vantyr-blob-errors-{}", Uuid::new_v4()));
    assert_eq!(
        crate::recall::blob_store::read_blob(&root, id, &reference, None)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::Other
    );
    std::fs::create_dir(&root).unwrap();
    assert_eq!(
        crate::recall::blob_store::read_blob(&root, id, &reference, None)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
    std::fs::remove_dir(&root).unwrap();
}

#[tokio::test]
async fn thumbnail_render_error_returns_already_read_original_without_reading_again() {
    let root = std::env::temp_dir().join(format!("vantyr-thumb-fallback-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let reference = format!("{}/20260101/{}.jpg", Uuid::new_v4(), Uuid::new_v4());
    let original = b"stored bytes that cannot decode as JPEG".to_vec();
    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let lease = Arc::new(gate.read_owned().await);
    assert_eq!(
        thumb_response(&root, &reference, 160, original.clone(), &lease, None).await,
        original,
        "fallback must preserve original bytes even if the source is no longer present"
    );
    assert!(!root.join(&reference).exists());
    assert!(!thumb_path(&root, &reference, 160).unwrap().exists());
    std::fs::remove_dir(&root).unwrap();
}

#[sqlx::test(migrations = false)]
async fn encrypted_blob_and_thumbnail_are_private_and_key_errors_preserve_db_rows(
    db: sqlx::PgPool,
) {
    use crate::recall::{blob_store, encryption::test_keyring};
    let (mut s, id, _, _) = fixture(db).await;
    let key_id = Uuid::new_v4();
    let keys = test_keyring(key_id, 11);
    Arc::get_mut(&mut s).unwrap().settings.recall_keyring = Some(keys.clone());
    let reference = format!("{id}/20260101/{}.jpg", Uuid::new_v4());
    let frame = add(&s, id, &reference).await;
    let root = &s.settings.screen_history_dir;
    crate::recall::encryption::test_initialize(root, &keys);
    let path = root.join(&reference);
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&image::DynamicImage::new_rgb8(640, 320))
        .unwrap();
    blob_store::write_path(root, &path, Some(&keys), &jpeg).unwrap();
    let encrypted = std::fs::read(&path).unwrap();
    assert_ne!(encrypted, jpeg);
    let response = request(s.clone(), id, frame).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .as_ref(),
        jpeg
    );
    let response = request_width(s.clone(), id, frame, Some(160)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let thumb = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(image::load_from_memory(&thumb).unwrap().width(), 160);
    let cached = thumb_path(root, &reference, 160).unwrap();
    assert_ne!(std::fs::read(&cached).unwrap(), thumb);
    assert_eq!(
        blob_store::read_path(root, &cached, Some(&keys)).unwrap(),
        thumb
    );

    // A plaintext cache in encrypted mode is never returned, even if someone
    // copies one into the cache directory. The authorized full image repairs it.
    std::fs::write(&cached, b"plaintext cache").unwrap();
    let response = request_width(s.clone(), id, frame, Some(160)).await;
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap(),
        thumb
    );
    assert_ne!(std::fs::read(&cached).unwrap(), thumb);

    for wrong_keys in [
        None,
        Some(test_keyring(key_id, 12)),
        Some(test_keyring(Uuid::new_v4(), 11)),
    ] {
        Arc::get_mut(&mut s).unwrap().settings.recall_keyring = wrong_keys;
        assert_eq!(
            request(s.clone(), id, frame).await.status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert!(present(&s, id, frame).await);
        assert_eq!(std::fs::read(&path).unwrap(), encrypted);
    }
    Arc::get_mut(&mut s).unwrap().settings.recall_keyring = Some(keys);
    std::fs::write(&path, &jpeg).unwrap();
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(present(&s, id, frame).await);
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(s.settings.screen_history_dir.join(".recall-encrypted")).unwrap();
    assert_eq!(
        request(s.clone(), id, frame).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(present(&s, id, frame).await);
    std::fs::remove_dir_all(&s.settings.screen_history_dir).unwrap();
}
