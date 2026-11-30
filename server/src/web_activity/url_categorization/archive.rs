//! Bounded parsing of public category archives. No archive path is extracted.
//! A private anonymous spool keeps multi-million-entry releases off the heap.
use anyhow::{bail, ensure, Result};
use flate2::read::GzDecoder;
use std::{
    collections::HashSet,
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Component, Path},
    time::{Duration, Instant},
};

pub(super) const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;
const MAX_EXPANDED: u64 = 512 * 1024 * 1024;
const MAX_SPOOL: u64 = 768 * 1024 * 1024;
const MAX_LINE: u64 = 8192;
const MAX_RECORDS: u64 = 8_000_000;
const MAX_LINES: u64 = 12_000_000;
const MAX_CATEGORIES: usize = 256;

pub(super) struct Prepared {
    pub file: File,
    pub records: u64,
    pub rejected: u64,
}

fn domain(raw: &str) -> Option<String> {
    let name = idna::domain_to_ascii(raw.trim_end_matches('.'))
        .ok()?
        .to_ascii_lowercase();
    if name.len() > 253
        || !name.contains('.')
        || name.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    Some(name)
}

fn prefix(raw: &str) -> Option<String> {
    let text = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    };
    let parsed = url::Url::parse(&text).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.host_str().is_none()
        || parsed.as_str().len() > 2348
    {
        return None;
    }
    Some(parsed.into())
}

pub(super) fn prepare(bytes: Vec<u8>, directory: &Path) -> Result<Prepared> {
    // This is the operator-configured writable app-data root, not a path from
    // the archive. First-run category setup must not depend on a screenshot.
    std::fs::create_dir_all(directory)?;
    prepare_bounded(bytes, directory, MAX_EXPANDED, MAX_SPOOL)
}

fn prepare_bounded(
    bytes: Vec<u8>,
    directory: &Path,
    expanded: u64,
    spool_limit: u64,
) -> Result<Prepared> {
    ensure!(
        bytes.len() as u64 <= MAX_DOWNLOAD,
        "category download exceeds its bound"
    );
    let deadline = Instant::now() + Duration::from_secs(180);
    let reader = GzDecoder::new(bytes.as_slice()).take(expanded + 1);
    let mut archive = tar::Archive::new(reader);
    let mut file = tempfile::tempfile_in(directory)?;
    let mut output = BufWriter::new(&mut file);
    let mut categories = HashSet::new();
    let mut paths = HashSet::new();
    let (mut records, mut rejected, mut lines, mut spool_bytes) = (0u64, 0u64, 0u64, 0u64);
    // Raw iteration never expands long-name/PAX metadata into an allocation.
    // Only bounded regular header paths are considered; metadata/link/sparse
    // entries are not category files and are never unpacked or followed.
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        ensure!(
            index < 2048 && Instant::now() < deadline,
            "category archive exceeds its bound"
        );
        let entry = entry?;
        ensure!(
            entry.size() <= expanded,
            "category archive entry exceeds its bound"
        );
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let mut parts = Vec::new();
        for part in path.components() {
            match part {
                Component::Normal(value) => parts.push(
                    value
                        .to_str()
                        .ok_or_else(|| anyhow::anyhow!("invalid archive path"))?
                        .to_owned(),
                ),
                Component::CurDir => (),
                _ => bail!("invalid archive path"),
            }
        }
        ensure!(
            parts.len() <= 8 && !path.to_string_lossy().contains('\\'),
            "invalid archive path"
        );
        let Some(root) = parts.iter().position(|part| part == "blacklists") else {
            continue;
        };
        if parts.len() != root + 3 {
            continue;
        }
        let key = &parts[root + 1];
        let kind = match parts[root + 2].as_str() {
            "domains" => 'd',
            "urls" => 'u',
            _ => continue,
        };
        ensure!(
            !key.is_empty()
                && key.len() <= 64
                && key.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b == b'_'
                    || b == b'-'),
            "invalid category key"
        );
        ensure!(
            paths.insert(parts.join("/")),
            "duplicate category archive path"
        );
        categories.insert(key.clone());
        ensure!(categories.len() <= MAX_CATEGORIES, "too many categories");
        let mut input = BufReader::new(entry);
        let mut line = Vec::new();
        loop {
            line.clear();
            let count = input
                .by_ref()
                .take(MAX_LINE + 1)
                .read_until(b'\n', &mut line)?;
            if count == 0 {
                break;
            }
            lines += 1;
            ensure!(
                count as u64 <= MAX_LINE && lines <= MAX_LINES && Instant::now() < deadline,
                "category lines exceed their bound"
            );
            let raw = match std::str::from_utf8(&line) {
                Ok(value) => value.trim(),
                Err(_) => {
                    rejected += 1;
                    continue;
                }
            };
            if raw.is_empty() || raw.starts_with('#') {
                continue;
            }
            let value = if raw.chars().any(char::is_control) {
                None
            } else if kind == 'd' {
                domain(raw)
            } else {
                prefix(raw)
            };
            let Some(value) = value else {
                rejected += 1;
                continue;
            };
            records += 1;
            spool_bytes = spool_bytes
                .checked_add((key.len() + value.len() + 4) as u64)
                .ok_or_else(|| anyhow::anyhow!("category spool exceeds its bound"))?;
            ensure!(
                records <= MAX_RECORDS && spool_bytes <= spool_limit,
                "category spool exceeds its bound"
            );
            writeln!(output, "{kind}\t{key}\t{value}")?;
        }
    }
    // Consume the gzip trailer too: truncated/oversize streams cannot become
    // a ready release just because an early tar end marker was encountered.
    let mut remainder = archive.into_inner();
    std::io::copy(&mut remainder, &mut std::io::sink())?;
    ensure!(
        remainder.limit() > 0 && records > 0 && Instant::now() < deadline,
        "empty, truncated or oversized category archive"
    );
    output.flush()?;
    drop(output);
    file.seek(SeekFrom::Start(0))?;
    Ok(Prepared {
        file,
        records,
        rejected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(files: &[(&str, &[u8])]) -> Vec<u8> {
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(gzip);
        for (path, content) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            archive.append_data(&mut header, path, *content).unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap()
    }
    #[test]
    fn bounded_archive_spools_normalized_records_and_counts_invalid_lines() {
        let directory = tempfile::tempdir().unwrap();
        let mut prepared = prepare(
            fixture(&[
                (
                    "release/blacklists/ads/domains",
                    b"Example.COM.\ninvalid host\n# comment\n",
                ),
                (
                    "release/blacklists/ads/urls",
                    b"example.org/path\nhttps://user:secret@example.org/path\n",
                ),
            ]),
            directory.path(),
        )
        .unwrap();
        let mut text = String::new();
        prepared.file.read_to_string(&mut text).unwrap();
        assert_eq!(
            text,
            "d\tads\texample.com\nu\tads\thttps://example.org/path\n"
        );
        assert_eq!((prepared.records, prepared.rejected), (2, 2));
        drop(prepared);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }
    #[test]
    fn archive_and_line_bombs_duplicates_and_truncation_fail_without_a_spool() {
        let directory = tempfile::tempdir().unwrap();
        let bytes = fixture(&[("blacklists/ads/domains", b"example.org\n")]);
        assert!(prepare_bounded(bytes.clone(), directory.path(), 512, MAX_SPOOL).is_err());
        assert!(prepare_bounded(bytes.clone(), directory.path(), MAX_EXPANDED, 1).is_err());
        assert!(prepare(bytes[..bytes.len() - 5].to_vec(), directory.path()).is_err());
        assert!(prepare(
            fixture(&[("blacklists/ads/domains", &vec![b'a'; 8193])]),
            directory.path()
        )
        .is_err());
        assert!(prepare(
            fixture(&[
                ("blacklists/ads/domains", b"example.org\n"),
                ("blacklists/ads/domains", b"other.org\n")
            ]),
            directory.path()
        )
        .is_err());
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[sqlx::test]
    async fn category_spool_activation_preserves_lkg_and_explicit_category_choices(
        pool: sqlx::PgPool,
    ) {
        use super::super::db;
        let directory = tempfile::tempdir().unwrap();
        db::settings::set_settings(&pool, true, true, super::super::LEGACY_SOURCE)
            .await
            .unwrap();
        let settings = db::settings::get_settings(&pool).await.unwrap();
        let bytes = fixture(&[("blacklists/ads/domains", b"original.example.org\n")]);
        let original_sha = crate::auth::secrets::sha256_hex_bytes(&bytes);
        db::lists::activate_release(
            &pool,
            &original_sha,
            prepare(bytes, directory.path()).unwrap(),
            &settings,
        )
        .await
        .unwrap();
        let category: i64 = sqlx::query_scalar("SELECT id FROM url_categories WHERE key='ads'")
            .fetch_one(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE url_categories SET enabled=false WHERE id=$1")
            .bind(category)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO url_category_overrides_domain(category_id,domain,note) VALUES($1,'custom.example.org','parent choice')")
            .bind(category).execute(&pool).await.unwrap();
        let bytes = fixture(&[("blacklists/ads/domains", b"replacement.example.org\n")]);
        let next_sha = crate::auth::secrets::sha256_hex_bytes(&bytes);
        let mut incomplete = prepare(bytes.clone(), directory.path()).unwrap();
        incomplete.records += 1;
        assert!(
            db::lists::activate_release(&pool, &next_sha, incomplete, &settings)
                .await
                .is_err()
        );
        assert_eq!(
            db::lists::active_release_sha(&pool)
                .await
                .unwrap()
                .as_deref(),
            Some(original_sha.as_str())
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT domain FROM url_category_domain_entries")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "original.example.org"
        );
        db::settings::set_settings(&pool, true, false, super::super::RECOMMENDED_SOURCE)
            .await
            .unwrap();
        assert!(db::lists::activate_release(
            &pool,
            &next_sha,
            prepare(bytes.clone(), directory.path()).unwrap(),
            &settings
        )
        .await
        .is_err());
        assert_eq!(
            db::lists::active_release_sha(&pool)
                .await
                .unwrap()
                .as_deref(),
            Some(original_sha.as_str())
        );
        let current = db::settings::get_settings(&pool).await.unwrap();
        db::lists::activate_release(
            &pool,
            &next_sha,
            prepare(bytes, directory.path()).unwrap(),
            &current,
        )
        .await
        .unwrap();
        assert_eq!(
            db::lists::active_release_sha(&pool)
                .await
                .unwrap()
                .as_deref(),
            Some(next_sha.as_str())
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT domain FROM url_category_domain_entries")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "replacement.example.org"
        );
        assert!(
            !sqlx::query_scalar::<_, bool>("SELECT enabled FROM url_categories WHERE id=$1")
                .bind(category)
                .fetch_one(&pool)
                .await
                .unwrap()
        );
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM url_category_overrides_domain WHERE domain='custom.example.org'").fetch_one(&pool).await.unwrap(), 1);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM url_categorization_release")
                .fetch_one(&pool)
                .await
                .unwrap(),
            2,
            "Failed transactions must not leave release records"
        );
        assert!(!db::settings::get_settings(&pool).await.unwrap().auto_update);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }
}
