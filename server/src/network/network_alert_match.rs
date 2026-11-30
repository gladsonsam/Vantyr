//! Pure bounded matching of retained network observations. This module neither
//! authenticates worker claims nor implements dedup, cooldown, DB or delivery.

use super::network_alert_dto::*;
use uuid::Uuid;

/// Construct only from the SAME screened/redacted representation persisted by
/// the intake transaction. No raw request, query, body or header input exists.
/// Fields are private so unchecked observations cannot reach the matcher.
#[derive(Clone, Debug)]
pub struct MatchObservation {
    source_key: NetworkSourceKey,
    device_id: Option<Uuid>,
    observation: RetainedObservation,
    decision: ObservedDecision,
    category: CategoryEvidence,
}

impl MatchObservation {
    pub fn from_retained(
        source_key: NetworkSourceKey,
        device_id: Option<Uuid>,
        observation: RetainedObservation,
        decision: ObservedDecision,
        category: CategoryEvidence,
    ) -> Result<Self, &'static str> {
        source_key.validate()?;
        if device_id.is_some_and(|id| id.is_nil()) {
            return Err("invalid device id");
        }
        match (&source_key, &observation) {
            (NetworkSourceKey::Dns { .. }, RetainedObservation::Dns { host }) => {
                validate_observed_dns_host(host)?;
                if matches!(&category, CategoryEvidence::Known { provenance }
                    if provenance.basis() != CategoryBasis::Domain)
                {
                    return Err("DNS supports domain category evidence only");
                }
            }
            (
                NetworkSourceKey::Proxy { .. },
                RetainedObservation::Http {
                    visibility,
                    host,
                    origin,
                    path,
                },
            ) => {
                validate_observed_proxy_origin(origin, host)?;
                let expected_scheme = match visibility {
                    HttpVisibility::PlainHttp => "http",
                    HttpVisibility::InspectedHttps => "https",
                    HttpVisibility::Connect => "connect",
                };
                let parsed = url::Url::parse(origin).map_err(|_| "invalid origin")?;
                if parsed.scheme() != expected_scheme {
                    return Err("visibility and origin disagree");
                }
                if *visibility == HttpVisibility::Connect
                    && !matches!(path, RetainedPath::Unavailable)
                {
                    return Err("CONNECT has no observable path");
                }
                if let RetainedPath::Available(value) = path {
                    validate_path(value)?;
                }
                if matches!(&category, CategoryEvidence::Known { provenance }
                    if provenance.basis() == CategoryBasis::SafeUrlPrefix)
                    && !matches!(path, RetainedPath::Available(_))
                {
                    return Err("URL category evidence requires a retained observable path");
                }
            }
            _ => return Err("source identity and observation kind disagree"),
        }
        Ok(Self {
            source_key,
            device_id,
            observation,
            decision,
            category,
        })
    }

    pub fn source_key(&self) -> &NetworkSourceKey {
        &self.source_key
    }
    pub fn retained(&self) -> &RetainedObservation {
        &self.observation
    }
    pub fn device_id(&self) -> Option<Uuid> {
        self.device_id
    }

    fn host(&self) -> &str {
        match &self.observation {
            RetainedObservation::Dns { host } | RetainedObservation::Http { host, .. } => host,
        }
    }

    fn path(&self) -> Option<&str> {
        match &self.observation {
            RetainedObservation::Http {
                path: RetainedPath::Available(path),
                ..
            } => Some(path),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchedField {
    Host,
    ObservablePath,
    Url,
    BlockedCategory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnevaluableReason {
    ObservablePathUnavailable,
    BlockedDecisionRequired,
    KnownCategoryRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchOutcome {
    Matched { field: MatchedField },
    NotMatched,
    NotEvaluable { reason: UnevaluableReason },
}

/// The caller supplies rules resolved under the authorized household lock.
/// This explicit context prevents a household-scoped rule becoming global.
/// At most 64 validated rules are checked; zero is a valid empty configuration.
pub fn evaluate_rules(
    household_id: Uuid,
    rules: &[ValidatedNetworkRule],
    event: &MatchObservation,
) -> Result<Vec<MatchOutcome>, &'static str> {
    if household_id.is_nil() || household_id != event.source_key.household_id() {
        return Err("observation is outside the rule household");
    }
    if rules.len() > MAX_RULES_PER_HOUSEHOLD || rules.len() > MAX_CHECKS_PER_EVENT {
        return Err("network rule check budget exceeded");
    }
    Ok(rules.iter().map(|rule| evaluate_one(rule, event)).collect())
}

fn evaluate_one(rule: &ValidatedNetworkRule, event: &MatchObservation) -> MatchOutcome {
    let rule = rule.settings();
    if !rule.enabled {
        return MatchOutcome::NotMatched;
    }
    if let NetworkScope::Device { device_id } = &rule.scope {
        if event.device_id != Some(*device_id) {
            return MatchOutcome::NotMatched;
        }
    }
    match &rule.condition {
        NetworkCondition::Keyword {
            target,
            pattern,
            case_insensitive,
            match_mode: LiteralMode::Substring,
        } => {
            let (haystack, field) = match target {
                KeywordTarget::Host => (event.host(), MatchedField::Host),
                KeywordTarget::ObservablePath => match event.path() {
                    Some(path) => (path, MatchedField::ObservablePath),
                    None => return unavailable_path(),
                },
            };
            let found = if *case_insensitive {
                // UTF-8 keyword bytes are bounded before this allocation.
                haystack.to_lowercase().contains(&pattern.to_lowercase())
            } else {
                haystack.contains(pattern)
            };
            matched(found, field)
        }
        NetworkCondition::Domain { host, mode } => {
            let actual = event.host();
            let found = actual == host
                || (*mode == DomainMode::Suffix
                    && actual
                        .strip_suffix(host.as_str())
                        .is_some_and(|prefix| prefix.ends_with('.')));
            matched(found, MatchedField::Host)
        }
        NetworkCondition::Path { host, path, mode } => {
            if event.host() != host {
                return MatchOutcome::NotMatched;
            }
            match event.path() {
                Some(actual) => matched(
                    path_matches(actual, path, *mode),
                    MatchedField::ObservablePath,
                ),
                None => unavailable_path(),
            }
        }
        NetworkCondition::Url { origin, path, mode } => {
            if event.path().is_none() {
                return unavailable_path();
            }
            let RetainedObservation::Http {
                origin: actual_origin,
                ..
            } = &event.observation
            else {
                return unavailable_path();
            };
            if actual_origin != origin {
                return MatchOutcome::NotMatched;
            }
            match event.path() {
                Some(actual) => matched(path_matches(actual, path, *mode), MatchedField::Url),
                None => unavailable_path(),
            }
        }
        NetworkCondition::BlockedCategory { category_key } => {
            if event.decision != ObservedDecision::Blocked {
                return MatchOutcome::NotEvaluable {
                    reason: UnevaluableReason::BlockedDecisionRequired,
                };
            }
            match &event.category {
                CategoryEvidence::Unknown => MatchOutcome::NotEvaluable {
                    reason: UnevaluableReason::KnownCategoryRequired,
                },
                CategoryEvidence::Known { provenance } => matched(
                    provenance.key() == category_key,
                    MatchedField::BlockedCategory,
                ),
            }
        }
    }
}

fn unavailable_path() -> MatchOutcome {
    MatchOutcome::NotEvaluable {
        reason: UnevaluableReason::ObservablePathUnavailable,
    }
}

fn matched(found: bool, field: MatchedField) -> MatchOutcome {
    if found {
        MatchOutcome::Matched { field }
    } else {
        MatchOutcome::NotMatched
    }
}

fn path_matches(actual: &str, expected: &str, mode: PathMode) -> bool {
    actual == expected
        || (mode == PathMode::SegmentPrefix
            && actual
                .strip_prefix(expected)
                .is_some_and(|rest| expected.ends_with('/') || rest.starts_with('/')))
}

// PROPOSED ONLY. Rules keep validate_host/validate_origin and their strict gates.
pub(super) fn validate_observed_dns_host(host: &str) -> Result<(), &'static str> {
    if host.len() > MAX_HOST_BYTES
        || super::dns_events_dto::normalize_domain(host).map_err(|_| "invalid observed DNS host")?
            != host
    {
        return Err("observed DNS host must be exact retained canonical bytes");
    }
    Ok(())
}
pub(super) fn validate_observed_proxy_origin(origin: &str, host: &str) -> Result<(), &'static str> {
    let canonical = if origin.starts_with("connect://") {
        super::proxy_events_dto::normalize_connect_origin(origin)
    } else {
        super::proxy_events_dto::normalize_origin(origin)
    };
    if host.len() > MAX_HOST_BYTES
        || origin.len() > MAX_ORIGIN_BYTES
        || canonical.map_err(|_| "invalid observed origin")? != origin
    {
        return Err("observed origin must be exact retained canonical bytes");
    }
    let parsed = url::Url::parse(origin).map_err(|_| "invalid observed origin")?;
    if parsed.host_str() != Some(host) {
        return Err("origin and host disagree");
    }
    // No DNS privacy filter here: proxy observation uses the exact persisted
    // proxy-origin contract, including source-valid Domain and typed IP hosts.
    Ok(())
}
