//! Applies an immutable snapshot from the shared DNS/domain-list engine.
//! Callers must supply the accepted household snapshot and replace the proxy
//! generation when it changes, closing older opaque tunnels too. This module
//! does not implement that application refresh/provisioning loop.
use vantyr_network_filter::{FilterOutcome, FilterSnapshot, SourceKind};
use vantyr_network_policy::Decision;

#[derive(Clone, Debug)]
pub struct FilterEvidence {
    pub source_id: String,
    pub source_kind: &'static str,
    pub revision: u64,
}

/// A list exception never overrides a parental rule. No match attribution is
/// invented when the maintained engine does not expose the matching entry.
pub(crate) fn apply(
    snapshot: Option<&FilterSnapshot>,
    host: &str,
    decision: &mut Decision,
) -> Option<FilterEvidence> {
    if !decision.allow {
        return None;
    }
    let snapshot = snapshot?;
    match snapshot.evaluate_hostname(host) {
        Some(FilterOutcome::Block { evidence }) => {
            decision.allow = false;
            decision.reason_code = match evidence.source_kind {
                SourceKind::List => "filter_list",
                SourceKind::Service => "blocked_service",
            }
            .into();
            decision.explanation = "Blocked by a selected domain list".into();
            Some(FilterEvidence {
                source_id: evidence.source_id,
                source_kind: match evidence.source_kind {
                    SourceKind::List => "list",
                    SourceKind::Service => "service",
                },
                revision: snapshot.revision(),
            })
        }
        Some(FilterOutcome::NoMatch | FilterOutcome::AllowException { .. }) => None,
        None => {
            decision.allow = false;
            decision.reason_code = "invalid_host".into();
            decision.explanation = "The request host is not valid".into();
            None
        }
    }
}
