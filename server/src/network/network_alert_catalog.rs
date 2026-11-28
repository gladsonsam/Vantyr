//! One MVCC statement over current LOCAL catalog state. No agent queue/download,
//! no network I/O and no late generation lock. 0095 versions every table writer.
use sqlx::PgConnection;
use super::network_alert_dto::{CategoryBasis, CategoryEvidence, ServerCategoryEvidence};

pub(super) async fn classify(conn: &mut PgConnection, host: &str, safe_url: Option<&str>) -> sqlx::Result<CategoryEvidence> {
    if host.is_empty() || host.len()>253 || safe_url.is_some_and(|url|url.len()>2348) {return Ok(CategoryEvidence::Unknown);}
    let suffixes: Vec<String> = host.split('.').enumerate().map(|(i,_)| host.split('.').skip(i).collect::<Vec<_>>().join(".")).collect();
    // Only exact canonical prefixes ending at a path segment boundary. This
    // deliberately does not import SQL LIKE wildcard semantics from agent lookup.
    let mut urls = Vec::new();
    if let Some(url) = safe_url {
        if let Some(scheme) = url.find("://") {
            if let Some(root) = url[scheme+3..].find('/') {
                let root = scheme+3+root;
                // Origin-only overrides are valid existing catalog entries.
                urls.push(url[..root].to_owned());
                for (i,_) in url[root..].match_indices('/') {
                    let end=root+i;
                    if end>root { urls.push(url[..end].to_owned()); }
                    urls.push(url[..=end].to_owned());
                    if urls.len()>256 {return Ok(CategoryEvidence::Unknown);}
                }
                urls.push(url.to_owned());
            }
        }
    }
    urls.sort();urls.dedup();
    if urls.len()>256 {return Ok(CategoryEvidence::Unknown);}
    let row: (i64,bool,Option<String>,Option<String>,Option<String>,Option<i32>) = sqlx::query_as(r"
WITH meta AS (
 SELECT g.revision,s.enabled,
  (SELECT count(*) FROM url_categorization_release WHERE active) AS releases,
  (SELECT id::text||':'||sha256 FROM url_categorization_release WHERE active ORDER BY id DESC LIMIT 1) AS release
 FROM network_alert_catalog_generation g JOIN url_categorization_settings s ON s.id=1 WHERE g.id=1
), raw AS (
 SELECT 0 AS priority,o.category_id,o.domain AS entry,'domain-override'::text AS source,0 AS basis FROM unnest($1::text[]) h(value) CROSS JOIN meta CROSS JOIN LATERAL
  (SELECT category_id,domain FROM url_category_overrides_domain WHERE domain=h.value ORDER BY category_id LIMIT 65) o WHERE meta.enabled
 UNION ALL SELECT 1,o.category_id,o.url_prefix,'url-override',1 FROM unnest($2::text[]) h(value) CROSS JOIN meta CROSS JOIN LATERAL
  (SELECT category_id,url_prefix FROM url_category_overrides_url WHERE url_prefix=h.value ORDER BY category_id LIMIT 65) o WHERE meta.enabled
 UNION ALL SELECT 2,e.category_id,e.domain,'ut1:'||meta.release,0 FROM unnest($1::text[]) h(value) CROSS JOIN meta CROSS JOIN LATERAL
  (SELECT category_id,domain FROM url_category_domain_entries WHERE domain=h.value ORDER BY category_id LIMIT 65) e
  WHERE meta.enabled AND meta.releases=1 AND meta.release ~ '^[0-9]+:[0-9a-f]{64}$'
 UNION ALL SELECT 3,e.category_id,e.url_prefix,'ut1:'||meta.release,1 FROM unnest($2::text[]) h(value) CROSS JOIN meta CROSS JOIN LATERAL
  (SELECT category_id,url_prefix FROM url_category_url_entries WHERE url_prefix=h.value ORDER BY category_id LIMIT 65) e
  WHERE meta.enabled AND meta.releases=1 AND meta.release ~ '^[0-9]+:[0-9a-f]{64}$'
), hits AS (SELECT raw.*,c.key FROM raw JOIN url_categories c ON c.id=raw.category_id WHERE c.enabled)
SELECT meta.revision,meta.enabled AND NOT EXISTS(SELECT 1 FROM raw GROUP BY priority,entry HAVING count(*)>64),h.key,h.entry,h.source,h.basis
 FROM meta LEFT JOIN LATERAL (SELECT * FROM hits ORDER BY priority,length(entry) DESC,key,entry,source LIMIT 1) h ON true")
        .bind(&suffixes).bind(&urls).fetch_one(conn).await?;
    if !row.1 || row.0<=0 { return Ok(CategoryEvidence::Unknown); }
    let (Some(key),Some(entry),Some(source),Some(basis))=(row.2,row.3,row.4,row.5) else { return Ok(CategoryEvidence::Unknown); };
    let id=crate::auth::secrets::sha256_hex_bytes(format!("{source}\0{key}\0{entry}").as_bytes());
    let classifier=if source.starts_with("ut1:") {
        format!("ut1:{}",source.rsplit(':').next().unwrap_or(""))
    } else {format!("network-{source}-v1")};
    Ok(match ServerCategoryEvidence::from_server_classifier(key,classifier,row.0 as u64,id,
        if basis==0 {CategoryBasis::Domain} else {CategoryBasis::SafeUrlPrefix}) {
        Ok(provenance)=>CategoryEvidence::Known {provenance},Err(_)=>CategoryEvidence::Unknown,
    })
}
