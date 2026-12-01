//! Concrete data contracts for the household network layer.
//!
//! These are *evidence and policy* records, not a claim that every browsing
//! action is observed. A DNS decision, a proxy decision and an agent browser
//! event may describe the same action: keep `source` and `correlation_id` so
//! consumers can join without tripling visit counts.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Deserialize a policy-bearing map without silently replacing an earlier
/// entry. Keys are checked after their typed deserialization, so alternative
/// UUID spellings that identify the same person/device are duplicates too.
/// Serialization is unchanged; callers retain their existing serde defaults.
pub fn deserialize_unique_btree_map<'de, D, K, V>(
    deserializer: D,
) -> Result<BTreeMap<K, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    K: Deserialize<'de> + Ord,
    V: Deserialize<'de>,
{
    struct UniqueMap<K, V>(std::marker::PhantomData<(K, V)>);

    impl<'de, K, V> serde::de::Visitor<'de> for UniqueMap<K, V>
    where
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
    {
        type Value = BTreeMap<K, V>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a policy map with unique typed keys")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut values = BTreeMap::new();
            while let Some(key) = map.next_key::<K>()? {
                match values.entry(key) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(map.next_value::<V>()?);
                    }
                    std::collections::btree_map::Entry::Occupied(_) => {
                        return Err(<A::Error as serde::de::Error>::custom(
                            "duplicate policy map key",
                        ));
                    }
                }
            }
            Ok(values)
        }
    }

    deserializer.deserialize_map(UniqueMap::<K, V>(std::marker::PhantomData))
}

pub type HouseholdId = Uuid;
pub type PersonId = Uuid;
pub type DeviceId = Uuid;
pub type AssignmentId = Uuid;
pub type SessionId = Uuid;
pub type ConnectionId = Uuid;
pub type PolicyRevision = u64;

/// The existing dashboard uses the strings `admin`/`operator`/`viewer`.
/// `NetworkAdmin` and `NetworkEvents` are *future, explicitly granted*
/// privileges: they are declared here so the policy layer has a boundary, but
/// this step does not change the server's role strings or UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    Operator,
    NetworkAdmin,
    NetworkEvents,
}

/// What a connection can actually enforce. Capabilities are advertised by the
/// connection itself; they are never inferred from an IP or MAC association.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    DomainFiltering,
    UrlFiltering,
    DecryptableHttps,
    AppRestrictions,
    RemoteDesktop,
    ScreenTimeSchedule,
}

/// UI-facing status: never show a stale "Protected" badge when a heartbeat is
/// lost or an agent is removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnforcementStatus {
    Enforced,
    Unsupported,
    BypassedByPolicy,
    Offline,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    PersonalComputer,
    Tablet,
    Tv,
    Phone,
    Iot,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Household {
    pub id: HouseholdId,
    pub name: String,
    /// IANA timezone, e.g. `Australia/Sydney`. All schedules evaluate here.
    pub timezone: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub id: PersonId,
    pub household_id: HouseholdId,
    pub display_name: String,
    /// External login links (OIDC subject, etc.). Present, not proof of who is
    /// currently sitting at a shared device.
    pub login_links: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssignmentRole {
    Owner,
    Administrator,
    Member,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    pub household_id: HouseholdId,
    pub label: String,
    pub kind: DeviceKind,
    /// A TV or shared tablet may have no verified current person. This flag
    /// makes that explicit rather than attributing use to the registered owner.
    pub shared: bool,
    pub default_profile: String,
    pub capabilities: BTreeSet<Capability>,
}

/// Many-to-many: several people may be assigned to one device, with roles.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Assignment {
    pub id: AssignmentId,
    pub person_id: PersonId,
    pub device_id: DeviceId,
    pub role: AssignmentRole,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSource {
    /// OS user session on an enrolled computer (subject to account mapping).
    AgentOsUser,
    /// Credential presented to the proxy CONNECT handshake.
    ProxyCredential,
    /// Parent temporarily asserts a person for a shared device; not equivalent
    /// to that person authenticating.
    ParentAssertion,
    /// Future native mobile enrollment.
    MobileEnrollment,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Assurance {
    /// Cryptographically authenticated (OS session, proxy credential, enrolled
    /// mobile identity). Required before person-specific rules can apply.
    Verified,
    /// A profile selector or nearby phone; an assertion only. Never grants
    /// person-specific or elevated rules on its own.
    Asserted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub device_id: DeviceId,
    /// `None` is a first-class state: unknown / shared viewer.
    pub verified_person: Option<PersonId>,
    pub source: SessionSource,
    pub assurance: Assurance,
    pub started_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked: bool,
}

impl Session {
    pub fn valid_at(&self, now: DateTime<Utc>) -> bool {
        !self.revoked && self.started_at <= now && now < self.expires_at
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    Agent,
    Dns,
    Proxy,
    Mobile,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Active,
    Offline,
    Revoked,
    Unknown,
}

/// An enrolled communication/coverage binding. DNS is a connection, not a
/// persistent authenticated session.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    pub id: ConnectionId,
    pub device_id: DeviceId,
    pub kind: ConnectionKind,
    /// Enrolled credential identity; a client-supplied name/header is not proof.
    pub enrolled_identity: Option<String>,
    pub capabilities: BTreeSet<Capability>,
    pub last_seen: DateTime<Utc>,
    pub status: ConnectionStatus,
}

impl Connection {
    pub fn online_at(&self, now: DateTime<Utc>, heartbeat_ttl_secs: u64) -> bool {
        self.status == ConnectionStatus::Active
            && (now - self.last_seen).num_seconds() as u64 <= heartbeat_ttl_secs
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Dns,
    Http,
    App,
    ScreenTime,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    DnsResolve {
        name: String,
    },
    HttpRequest {
        host: String,
        path: String,
    },
    /// Tunnel admission has an authority but no observed HTTP path. URL path
    /// rules apply only to later decrypted HttpRequest actions.
    HttpConnect {
        host: String,
    },
    AppLaunch {
        exe: String,
    },
    ScreenTime,
}

impl Action {
    pub fn kind(&self) -> ActionKind {
        match self {
            Self::DnsResolve { .. } => ActionKind::Dns,
            Self::HttpRequest { .. } => ActionKind::Http,
            Self::HttpConnect { .. } => ActionKind::Http,
            Self::AppLaunch { .. } => ActionKind::App,
            Self::ScreenTime => ActionKind::ScreenTime,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleMatcher {
    DomainSuffix(String),
    HostExact(String),
    Category(String),
    Any,
    /// HTTP-only. Matches one host and the exact canonical percent-encoded
    /// path bytes. The query is not part of the match: the caller supplies a
    /// canonical path with query and fragment removed. Never matches a DNS,
    /// App or ScreenTime action.
    HttpPathExact {
        host: String,
        path: String,
    },
    /// HTTP-only. Matches one host and a segment-boundary prefix of the
    /// canonical percent-encoded path bytes: `/feed` matches `/feed` and
    /// `/feed/x` but not `/feedback`. Never matches a DNS, App or ScreenTime
    /// action.
    HttpPathPrefix {
        host: String,
        path: String,
    },
}

/// Host comparison shared by the existing domain matchers and the HTTP path
/// matchers. A single trailing dot and ASCII case are normalised; no other
/// transformation is performed.
fn normalized_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// True when `prefix` covers only whole segments of `path`: either the whole
/// path is the prefix, or the next path byte is `/`. One trailing `/` on the
/// prefix is ignored, so `/feed/` behaves as `/feed` and cannot silently
/// under-match `/feed/x`. Matching is on canonical percent-encoded bytes, so
/// no decoding or case folding happens here.
///
/// Exposed so an enforcing caller can check the same boundary rule on bytes it
/// has canonicalised itself.
pub fn segment_boundary_prefix(path: &[u8], prefix: &[u8]) -> bool {
    if prefix == b"/" {
        return path.starts_with(b"/");
    }
    let prefix = match prefix {
        [head @ .., b'/'] if !head.is_empty() => head,
        _ => prefix,
    };
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.first() == Some(&b'/'))
}

impl RuleMatcher {
    pub(crate) fn matches(&self, action: &Action) -> bool {
        let (host, path) = match action {
            Action::DnsResolve { name } => (name.as_str(), ""),
            Action::HttpRequest { host, path } => (host.as_str(), path.as_str()),
            Action::HttpConnect { host } => (host.as_str(), ""),
            Action::AppLaunch { exe } => (exe.as_str(), ""),
            Action::ScreenTime => ("", ""),
        };
        let host = normalized_host(host);
        match self {
            Self::Any => true,
            Self::HostExact(want) => host == normalized_host(want),
            Self::DomainSuffix(suffix) => {
                let suffix = suffix.trim_start_matches('.').to_ascii_lowercase();
                host == suffix || host.ends_with(&format!(".{suffix}"))
            }
            // Category matching is supplied by an external classifier. The
            // pure engine accepts the category tag carried on the action's host
            // field for now; production feeds are separate product work.
            Self::Category(category) => path.eq_ignore_ascii_case(category),
            // The slice above is "" for non-HTTP actions, so the explicit
            // action-kind guard is what keeps path rules out of DNS/App/
            // ScreenTime evaluation. Bytes are compared as supplied.
            Self::HttpPathExact {
                host: want_host,
                path: want_path,
            } => {
                matches!(action, Action::HttpRequest { .. })
                    && host == normalized_host(want_host)
                    && path.as_bytes() == want_path.as_bytes()
            }
            Self::HttpPathPrefix {
                host: want_host,
                path: want_path,
            } => {
                matches!(action, Action::HttpRequest { .. })
                    && host == normalized_host(want_host)
                    && segment_boundary_prefix(path.as_bytes(), want_path.as_bytes())
            }
        }
    }
}

/// A schedule in an explicit IANA timezone. `start_minute`/`end_minute` are
/// minutes from local midnight (0..=1440); `end <= start` spans midnight.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    /// Days on which a window starts; chrono numbers: Monday = 0 … Sunday = 6.
    pub weekdays: Vec<u8>,
    pub start_minute: u32,
    pub end_minute: u32,
    pub timezone: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Allow,
    Deny,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub effect: Effect,
    pub matcher: RuleMatcher,
    pub schedule: Option<Schedule>,
    pub reason: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExceptionScope {
    Device(DeviceId),
    Person(PersonId),
    DeviceAction {
        device_id: DeviceId,
        action: ActionKind,
    },
}

impl ExceptionScope {
    pub(crate) fn matches(
        &self,
        device_id: DeviceId,
        action: &Action,
        person: Option<PersonId>,
    ) -> bool {
        match self {
            Self::Device(id) => *id == device_id,
            Self::Person(id) => Some(*id) == person,
            Self::DeviceAction {
                device_id: id,
                action: kind,
            } => *id == device_id && *kind == action.kind(),
        }
    }
}

/// A temporary relaxation: authenticated approver, narrow scope, hard expiry
/// and an explicit return path (do not reassign the device permanently).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Exception {
    pub id: String,
    pub approver: PersonId,
    pub approved_at: DateTime<Utc>,
    pub scope: ExceptionScope,
    pub rules: Vec<Rule>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl Exception {
    pub fn valid_at(&self, now: DateTime<Utc>) -> bool {
        self.approved_at <= now && now < self.expires_at && self.revoked_at.is_none()
    }
}

/// Maximum number of explicit managed device-profile bindings in one policy.
pub const MAX_DEVICE_PROFILE_ASSIGNMENTS: usize = 256;
pub const MAX_MANAGED_PROFILE_NAME_BYTES: usize = 64;

/// Server-managed selection at the existing device rule layer. This does not
/// establish a person identity, assurance, device ownership or adulthood.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceProfileAssignments {
    #[serde(deserialize_with = "deserialize_unique_btree_map")]
    pub by_device: std::collections::BTreeMap<DeviceId, String>,
    /// Explicit existing deny-only profile for every unmapped/unknown device.
    pub fallback_profile: String,
}

/// A versioned household baseline plus device/person rules and exceptions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    pub household_id: HouseholdId,
    pub revision: PolicyRevision,
    /// Non-overridable safety rules. Only `Deny` belongs here; the evaluator
    /// ignores any `Allow` in the baseline so an exception cannot weaken it.
    pub baseline: Vec<Rule>,
    /// Keyed by profile name; selection uses the managed map when present,
    /// otherwise the local `Device::default_profile`.
    #[serde(deserialize_with = "deserialize_unique_btree_map")]
    pub device_profiles: std::collections::BTreeMap<String, Vec<Rule>>,
    /// Keyed by verified person. Only consulted with a verified, active session.
    #[serde(deserialize_with = "deserialize_unique_btree_map")]
    pub person_rules: std::collections::BTreeMap<PersonId, Vec<Rule>>,
    pub exceptions: Vec<Exception>,
    pub default_effect: Effect,
    pub timezone: String,
    /// If the effective snapshot is older than this, fail closed for new
    /// allows (the worker keeps last-known-good denies). Zero explicitly means
    /// a locally administered configuration that persists until changed.
    /// Remote publication boundaries continue to require a positive lifetime.
    pub stale_after_secs: u64,
    /// Bounded retention for network events. `0` (unlimited) is NOT accepted —
    /// the existing retention convention in the server must not be reused here.
    pub event_retention_secs: u64,
    pub published_at: DateTime<Utc>,
    /// None preserves local profile selection and the previous canonical bytes.
    /// Some is persisted losslessly by each worker's strict configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_profile_assignments: Option<DeviceProfileAssignments>,
}

impl Policy {
    /// Validate managed references independently of a particular action. Scope
    /// membership in household inventory is checked by the publishing server.
    pub fn validate_device_profile_assignments(&self) -> Result<(), &'static str> {
        let Some(assignments) = &self.device_profile_assignments else {
            return Ok(());
        };
        if self.default_effect != Effect::Deny {
            return Err("managed profiles require household default deny");
        }
        if assignments.by_device.len() > MAX_DEVICE_PROFILE_ASSIGNMENTS {
            return Err("too many managed device profile assignments");
        }
        let valid_name = |name: &str| {
            !name.is_empty()
                && name.len() <= MAX_MANAGED_PROFILE_NAME_BYTES
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        };
        if !valid_name(&assignments.fallback_profile) {
            return Err("invalid managed fallback profile name");
        }
        let fallback = self
            .device_profiles
            .get(&assignments.fallback_profile)
            .ok_or("managed fallback profile does not exist")?;
        if fallback.iter().any(|rule| rule.effect != Effect::Deny) {
            return Err("managed fallback profile must contain only deny rules");
        }
        for (device, profile) in &assignments.by_device {
            if device.is_nil() {
                return Err("managed device id must not be nil");
            }
            if !valid_name(profile) {
                return Err("invalid managed device profile name");
            }
            if !self.device_profiles.contains_key(profile) {
                return Err("managed device profile does not exist");
            }
        }
        Ok(())
    }

    /// One selector shared by evaluation and opaque-tunnel capability preflight.
    /// It changes only profile selection at the device layer. Higher layers
    /// retain their existing authenticated identity/exception precedence.
    pub fn effective_device_profile<'a>(&'a self, device: &'a Device) -> &'a str {
        match &self.device_profile_assignments {
            Some(assignments) => assignments
                .by_device
                .get(&device.id)
                .filter(|_| !device.id.is_nil())
                .map(String::as_str)
                .unwrap_or(&assignments.fallback_profile),
            None => &device.default_profile,
        }
    }
}

/// A separate credential family for DNS/proxy gateways. This is deliberately
/// NOT `agents.api_token_hash`, an enrollment claim/invite, or a module grant,
/// and network enrollment must never call the existing agent `policy_push`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GatewayCredential {
    pub id: Uuid,
    pub household_id: HouseholdId,
    /// The worker this credential is scoped to, e.g. `dns-worker-1`.
    pub gateway_id: String,
    /// Argon2/PHC hash of a worker secret; never an agent token hash.
    pub secret_hash: String,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub allowed_commands: BTreeSet<GatewayCommand>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayCommand {
    FetchPolicy,
    ReportDecision,
    AckPolicy,
    ReportHealth,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionSource {
    SafetyBaseline,
    AuthorizedException,
    VerifiedPerson,
    DeviceDefault,
    HouseholdDefault,
    StalePolicyFailClosed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectiveIdentity {
    VerifiedPerson(PersonId),
    SharedDevice,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub allow: bool,
    pub reason_code: String,
    pub explanation: String,
    pub policy_revision: PolicyRevision,
    pub applied_rule: Option<String>,
    pub source: DecisionSource,
    pub effective_identity: EffectiveIdentity,
    /// Per-connection enforcement status; an enforced decision is not the same
    /// as a verified attribution of who performed the action.
    pub enforcement: std::collections::BTreeMap<Capability, EnforcementStatus>,
    pub evaluated_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    Agent,
    Dns,
    Proxy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceQuality {
    VerifiedSession,
    NetworkOnly,
    Asserted,
    Correlated,
}

/// One decision/event record. Join on `correlation_id` instead of counting
/// three sources as three visits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub household_id: HouseholdId,
    pub device_id: DeviceId,
    /// `None` for a TV or unknown viewer — never fill in the registered owner.
    pub person_id: Option<PersonId>,
    pub source: EventSource,
    pub action: Action,
    pub decision: Decision,
    pub evidence: EvidenceQuality,
    pub correlation_id: Option<String>,
    pub enforcing_component: String,
}

#[cfg(test)]
mod map_deserialization_tests {
    use super::*;
    use serde::de::value::{Error, MapDeserializer};

    #[test]
    fn unique_map_rejects_duplicate_string_keys_before_replacement() {
        let input =
            MapDeserializer::<_, Error>::new([("profile", 1u8), ("profile", 2u8)].into_iter());
        let result: Result<BTreeMap<String, u8>, Error> = deserialize_unique_btree_map(input);
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("duplicate policy map key"));
    }

    #[test]
    fn unique_map_rejects_uuid_spelling_aliases_after_typed_parsing() {
        let id = Uuid::parse_str("abcdefab-cdef-4abc-8def-abcdefabcdef").unwrap();
        for alias in [id.to_string().to_uppercase(), id.simple().to_string()] {
            let input =
                MapDeserializer::<_, Error>::new([(id.to_string(), 1u8), (alias, 2u8)].into_iter());
            let result: Result<BTreeMap<Uuid, u8>, Error> = deserialize_unique_btree_map(input);
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("duplicate policy map key"));
        }
    }

    #[test]
    fn unique_map_preserves_distinct_typed_keys_and_values() {
        let input = MapDeserializer::<_, Error>::new([("a", 1u8), ("b", 2u8)].into_iter());
        let result: BTreeMap<String, u8> = deserialize_unique_btree_map(input).unwrap();
        assert_eq!(
            result,
            BTreeMap::from([("a".to_owned(), 1), ("b".to_owned(), 2)])
        );
    }
}
