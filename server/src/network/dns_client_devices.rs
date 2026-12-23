//! Which household device currently holds each client address in the DNS log.
//!
//! Computed at read time from the same router and agent observations the device
//! pages use, and never stored. An address match identifies a device, never a
//! person, and never feeds policy. It only covers lookups made since the device
//! was continuously seen at that address, so an address handed to another device
//! does not pull the previous holder's history with it.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::{agent_observations, router_observations};
use crate::{error::ApiResult, state::AppState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressDevice {
    pub address: String,
    /// Start of the unbroken observation of this device at this address.
    pub since: DateTime<Utc>,
    pub device_id: Uuid,
    pub label: String,
}

pub async fn current(state: &AppState, hid: Uuid) -> ApiResult<Vec<AddressDevice>> {
    let mut seen = router_observations::current_addresses(&state.db, hid).await?;
    let keys: HashMap<String, Uuid> = sqlx::query_as(
        "SELECT canonical_key,id FROM network_devices WHERE household_id=$1 AND removed_at IS NULL",
    )
    .bind(hid)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .collect();
    for agent in agent_observations::bindings(state, hid).await? {
        let Some(device_id) = agent["mac"].as_str().and_then(|mac| keys.get(mac)) else {
            continue;
        };
        if let (Some(address), Some(Ok(since))) = (
            agent["address"].as_str(),
            agent["since"].as_str().map(str::parse::<DateTime<Utc>>),
        ) {
            seen.push((address.to_owned(), *device_id, since));
        }
    }
    resolve(&state.db, hid, seen).await
}

/// Keep the addresses only one device holds, under the device they are shown as.
async fn resolve(
    pool: &PgPool,
    hid: Uuid,
    seen: Vec<(String, Uuid, DateTime<Utc>)>,
) -> ApiResult<Vec<AddressDevice>> {
    // A merged device appears as its primary record.
    let shown: HashMap<Uuid, (Uuid, String)> = sqlx::query_as::<_, (Uuid, Uuid, String)>(
        "SELECT d.id,p.id,p.label FROM network_devices d LEFT JOIN network_device_links l ON l.household_id=d.household_id AND l.secondary_device_id=d.id JOIN network_devices p ON p.household_id=d.household_id AND p.id=COALESCE(l.primary_device_id,d.id) WHERE d.household_id=$1",
    )
    .bind(hid)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(id, primary, label)| (id, (primary, label)))
    .collect();
    let mut held: HashMap<String, Option<AddressDevice>> = HashMap::new();
    for (address, device_id, since) in seen {
        let Some((device_id, label)) = shown.get(&device_id).cloned() else {
            continue;
        };
        match held.get_mut(&address) {
            Some(Some(holder)) if holder.device_id == device_id => {
                holder.since = holder.since.min(since);
            }
            Some(holder) => *holder = None,
            None => {
                let holder = AddressDevice {
                    address: address.clone(),
                    since,
                    device_id,
                    label,
                };
                held.insert(address, Some(holder));
            }
        }
    }
    Ok(held.into_values().flatten().collect())
}
