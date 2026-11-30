//! Small, versioned suggestions for the existing DNS subscription pipeline.
//!
//! The category describes a list's purpose, never a verified classification of
//! an individual domain. Built-in IDs cannot be rebound to unrelated URLs.
use std::sync::Arc;

use axum::{
    extract::{Extension, Path, State},
    Json,
};
use serde::Serialize;
use uuid::Uuid;

use super::{
    authz,
    dns_management_dto::{ListFormatDto, SourceMetadataDto, SubscriptionSourceDto},
};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockCategory {
    Mixed,
    Adult,
    Gambling,
}

struct Definition {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    category: BlockCategory,
    category_label: &'static str,
    file: &'static str,
    recommended: bool,
}

const DEFINITIONS: &[Definition] = &[
    Definition {
        id: "hagezi-light",
        title: "Everyday ad blocking",
        description: "A conservative starting list for ads, trackers and some threats. Choose this once; overlapping baseline lists are unnecessary.",
        category: BlockCategory::Mixed,
        category_label: "Ads, trackers and threats",
        file: "light.txt",
        recommended: true,
    },
    Definition {
        id: "hagezi-nsfw",
        title: "Adult content",
        description: "An optional list of adult-content domains. Domain blocking cannot identify every page's content.",
        category: BlockCategory::Adult,
        category_label: "Adult content",
        file: "nsfw.txt",
        recommended: false,
    },
    Definition {
        id: "hagezi-gambling-mini",
        title: "Gambling",
        description: "An optional, size-reduced list of gambling-related domains.",
        category: BlockCategory::Gambling,
        category_label: "Gambling",
        file: "gambling.mini.txt",
        recommended: false,
    },
];

const HOMEPAGE: &str = "https://github.com/hagezi/dns-blocklists";
const LICENSE: &str = "https://github.com/hagezi/dns-blocklists/blob/main/LICENSE";

fn source_url(definition: &Definition) -> String {
    format!(
        "https://raw.githubusercontent.com/hagezi/dns-blocklists/main/adblock/{}",
        definition.file
    )
}

#[derive(Debug, Serialize)]
pub struct CatalogItem {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub category: BlockCategory,
    pub category_label: &'static str,
    pub homepage: &'static str,
    pub license_url: &'static str,
    pub recommended: bool,
    /// Pass this directly to the existing `add_list` operation. A single
    /// management PATCH can add/set multiple selected lists atomically.
    pub source: SubscriptionSourceDto,
}

#[derive(Debug, Serialize)]
pub struct BlockingCatalog {
    pub version: &'static str,
    pub recommended_ids: Vec<&'static str>,
    pub lists: Vec<CatalogItem>,
}

pub fn catalog() -> BlockingCatalog {
    BlockingCatalog {
        version: "2026-11-28",
        recommended_ids: DEFINITIONS
            .iter()
            .filter(|d| d.recommended)
            .map(|d| d.id)
            .collect(),
        lists: DEFINITIONS
            .iter()
            .map(|d| CatalogItem {
                id: d.id,
                title: d.title,
                description: d.description,
                category: d.category,
                category_label: d.category_label,
                homepage: HOMEPAGE,
                license_url: LICENSE,
                recommended: d.recommended,
                source: SubscriptionSourceDto {
                    id: d.id.to_owned(),
                    url: source_url(d),
                    format: ListFormatDto::Abp,
                    enabled: true,
                    interval_secs: Some(86_400),
                    max_stale_secs: Some(259_200),
                    metadata: SourceMetadataDto {
                        title: format!("HaGeZi — {}", d.title),
                        publisher: "HaGeZi".to_owned(),
                        license: "GPL-3.0".to_owned(),
                    },
                },
            })
            .collect(),
    }
}

pub fn title_for_source(id: &str) -> Option<&'static str> {
    DEFINITIONS.iter().find(|d| d.id == id).map(|d| d.title)
}

pub fn category_for_source(id: &str) -> Option<BlockCategory> {
    DEFINITIONS.iter().find(|d| d.id == id).map(|d| d.category)
}

/// Reserved IDs keep their source identity. A custom list may use any other
/// valid ID, but cannot silently acquire a built-in category by renaming it.
pub fn validate_curated_source(source: &SubscriptionSourceDto) -> ApiResult<()> {
    if let Some(definition) = DEFINITIONS.iter().find(|d| d.id == source.id) {
        if source.url != source_url(definition) || source.format != ListFormatDto::Abp {
            return Err(ApiError::bad_request(
                "curated source ID requires its catalog URL and format",
            ));
        }
    }
    Ok(())
}

pub async fn get_catalog(
    Path(hid): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<BlockingCatalog>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    Ok(Json(catalog()))
}

#[cfg(test)]
mod tests {
    use super::super::dns_management_dto::{validate_config, ManagementConfig};
    use super::*;

    #[test]
    fn suggestions_are_valid_and_do_not_duplicate_the_baseline() {
        let catalog = catalog();
        assert_eq!(catalog.recommended_ids, vec!["hagezi-light"]);
        for item in catalog.lists {
            validate_config(&ManagementConfig {
                sources: vec![item.source],
                ..Default::default()
            })
            .unwrap();
        }
        assert_eq!(
            category_for_source("hagezi-light"),
            Some(BlockCategory::Mixed)
        );
        assert_eq!(category_for_source("custom-list"), None);
    }

    #[test]
    fn reserved_source_id_cannot_be_rebound_to_unrelated_content() {
        let mut source = catalog().lists.remove(0).source;
        source.url = "https://lists.example.net/unrelated.txt".to_owned();
        assert!(validate_curated_source(&source).is_err());
        source.id = "my-custom-list".to_owned();
        assert!(validate_curated_source(&source).is_ok());
    }
}
