//! Query handler connecting the maintained Hickory wire machinery to the
//! accepted policy evaluator.
//!
//! Allowed questions are answered by the immutable catalog snapshot (local
//! zones and forwarding resolver) or by an operator-configured exact-domain
//! answer override carried in that same snapshot. The handler inspects the
//! answer the client would receive; if an allowed alias resolves to a denied
//! target, the answer is replaced with the configured denial. Denied questions
//! are answered directly with a library-built message. No DNS/TLS wire format
//! is authored here.
//!
//! Scope of alias inspection: `CNAME` records, `A`/`AAAA` answers at a
//! different owner, and `SVCB`/`HTTPS` targets (both AliasMode and ServiceMode,
//! including the root-target rules) are checked. `DNAME` and other redirection
//! mechanisms are NOT covered in this slice, so this worker makes no claim
//! that every possible DNS alias form is protected. TSIG-signed queries are
//! likewise not guaranteed: the capture path does not validate keys, and
//! signatures are not preserved when an allowed answer is rebuilt.
//!
//! Immutable list `$dnsrewrite` selections are another answer source in this
//! same snapshot. They are gated by the one policy/filter decision, applied
//! after SafeSearch and operator exact rewrites, and shaped from the accepted
//! typed compiler contract. A list CNAME is returned as an alias for the client
//! to resolve with a follow-up query; no glue is synthesized here. A TXT value
//! becomes one verbatim Hickory TXT character string under the original owner.
//! A configured suppression (`NOERROR`/NODATA, `NXDOMAIN` or `REFUSED`) returns an
//! empty answer at the configured header code without consulting an upstream;
//! it is an answer source, never a household or list denial.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use chrono::Utc;
use hickory_server::net::runtime::Time;
use hickory_server::net::NetError;
use hickory_server::proto::op::{Edns, Message, MessageType, Metadata, OpCode, ResponseCode};
use hickory_server::proto::rr::rdata::svcb::{IpHint, Mandatory, SvcParamKey, SvcParamValue};
use hickory_server::proto::rr::rdata::{
    A as AData, AAAA as AaaaData, CNAME as CnameData, HTTPS, SVCB, TXT,
};
use hickory_server::proto::rr::{Name, RData, Record, RecordType};
use hickory_server::proto::serialize::binary::BinEncoder;
use hickory_server::server::{Request, RequestHandler, ResponseHandler, ResponseInfo};
use hickory_server::zone_handler::{MessageResponse, MessageResponseBuilder};
use ipnet::IpNet;
use tracing::{debug, warn};
use uuid::Uuid;
use vantyr_network_filter::{
    DnsRewrite, DnsRewriteRecords, DnsRewriteValue, FilterOutcome, SuppressionRcode,
};

use crate::admission::{Admission, AdmissionDenial};
use crate::config::{DenyConfig, RecordSpec};
use crate::endpoint::Transport;
use crate::events::{protocol_label, query_type_label, EventQueue, FinalDecision, FlagsDto};
use crate::policy::DecisionView;
use crate::runtime::{RuntimeSnapshot, SnapshotHandle};
use crate::verification::{ChallengeRegistry, LiveIdentity};

/// Bounded TTL for the synthetic CNAME. Upstream A/AAAA records keep their own
/// TTLs from the maintained resolver.
const SAFE_SEARCH_CNAME_TTL: u32 = 60;
/// Fixed TTL for records synthesized from an immutable list rewrite. Unlike an
/// operator exact rewrite, a list rule carries no operator TTL field.
const LIST_REWRITE_TTL: u32 = 60;
/// A single SafeSearch answer may not grow beyond this many records. A CNAME
/// plus an unbounded upstream alias chain is refused rather than released.
const MAX_SAFE_SEARCH_ANSWERS: usize = 16;

/// Captures the exact response the catalog produced so the handler can check
/// CNAME targets before anything reaches the client.
#[derive(Clone, Default)]
struct CaptureHandler {
    encoded: Arc<Mutex<Option<Vec<u8>>>>,
    /// Set only when the maintained encoder itself fails, so the journal never
    /// mistakes an encode failure for a response that was actually sent.
    encode_failed: Arc<AtomicBool>,
}

#[async_trait]
impl ResponseHandler for CaptureHandler {
    async fn send_response<'a>(
        &mut self,
        response: MessageResponse<
            '_,
            'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
        >,
    ) -> Result<ResponseInfo, NetError> {
        let mut bytes = Vec::with_capacity(512);
        let mut encoder = BinEncoder::new(&mut bytes);
        let info = match response.destructive_emit(&mut encoder) {
            Ok(info) => info,
            Err(error) => {
                self.encode_failed.store(true, Ordering::Relaxed);
                // `destructive_emit` yields ProtoError; this seam is pinned to
                // `Result<ResponseInfo, NetError>`. Use the maintained wrapper
                // rather than inventing an error type.
                return Err(NetError::Proto(error));
            }
        };
        *self
            .encoded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(bytes);
        Ok(info)
    }
}

#[cfg(test)]
type TestAdmissionCheck = Arc<dyn Fn(IpAddr) -> Option<AdmissionDenial> + Send + Sync>;

/// Policy-filtering request handler. Each request clones one immutable
/// snapshot under a brief read lock, then uses only that snapshot for policy,
/// catalog and denial. No lock is held across an upstream lookup or `.await`.
#[derive(Clone)]
pub struct FilteringHandler {
    current: SnapshotHandle,
    /// Optional opt-in event channel. `None` keeps the resolver exactly as it
    /// was before event reporting existed; `Some` never blocks a query.
    events: Option<Arc<EventQueue>>,
    /// Empty-by-default exact-nonce registry, shared with the DnsServer that
    /// installs challenges through the authenticated management pull.
    challenges: Arc<RwLock<ChallengeRegistry>>,
    // Unit tests may inject the SAME maintained Admission with its FakeClock.
    // This field and dispatch branch do not exist in production builds.
    #[cfg(test)]
    test_admission_check: Option<TestAdmissionCheck>,
}

impl FilteringHandler {
    pub(crate) fn with_events(
        current: SnapshotHandle,
        events: Option<Arc<EventQueue>>,
        challenges: Arc<RwLock<ChallengeRegistry>>,
    ) -> Self {
        Self {
            current,
            events,
            challenges,
            #[cfg(test)]
            test_admission_check: None,
        }
    }

    fn check_admission(&self, source: IpAddr, admission: &Admission) -> Option<AdmissionDenial> {
        #[cfg(test)]
        if let Some(check) = &self.test_admission_check {
            return check(source);
        }
        admission.check(source)
    }

    /// Current full-policy coordinates from the one frozen snapshot. The
    /// maintained digest is computed only for an exact registered name, never
    /// on ordinary traffic, and never from a reduced policy.
    fn live_identity(snapshot: &RuntimeSnapshot) -> LiveIdentity {
        LiveIdentity {
            policy_revision: snapshot.revision,
            policy_published_at: snapshot.published_at,
            policy_sha256: crate::policy_digest(&snapshot.policy)
                .expect("full policy serializes canonically"),
        }
    }

    /// Exact private TXT answer through the maintained builder and the same
    /// `send_allowed` normalisation used by allowed answers. One character
    /// string, zero TTL, no upstream, no cache and no log of name or proof.
    async fn answer_challenge<R: ResponseHandler>(
        &self,
        request: &Request,
        handle: &mut R,
        qname: &Name,
        challenge: &crate::verification::ChallengeCandidate,
    ) -> ResponseInfo {
        let rdata =
            RData::TXT(TXT::try_from(challenge.proof.clone()).expect("validated 64-hex proof"));
        let message = Self::records_message(request, qname, std::iter::once((0, rdata)));
        match self.send_allowed(request, handle, message).await {
            Ok(info) => info,
            Err(error) => {
                warn!(%error, "failed to send challenge response");
                error_response(request, ResponseCode::ServFail)
            }
        }
    }

    /// Common, evidence-free fields of one observation. Every terminal path
    /// starts here and fills in only the decision it actually made, so no path
    /// can fabricate a device, a revision or a filter conclusion.
    fn base_decision(
        request: &Request,
        qname: &Name,
        qtype: RecordType,
        protocol: hickory_server::net::xfer::Protocol,
    ) -> FinalDecision {
        FinalDecision {
            event_id: Uuid::new_v4(),
            observed_at: Utc::now(),
            device_id: None,
            name: qname.to_string().to_ascii_lowercase(),
            query_type: query_type_label(qtype).unwrap_or("").to_owned(),
            protocol: protocol_label(protocol).to_owned(),
            // No policy has run yet. A decision is recorded only when the
            // evaluator actually produces one; until then this stays None.
            allow: None,
            reason_code: String::new(),
            policy_revision: None,
            applied_rule: None,
            filter_blocked: false,
            filter_source_id: None,
            filter_source_kind: None,
            denied_alias_target: None,
            flags: FlagsDto {
                rd: request.metadata.recursion_desired,
                cd: request.metadata.checking_disabled,
                ra: request.metadata.recursion_available,
                ad: request.metadata.authentic_data,
            },
            // Observed transport peer only. It may be a NAT/router address; it
            // is never a person id and is never reverse-resolved.
            client_addr: Some(request.src().ip().to_string()),
            response_rcode: None,
            response_outcome: None,
            response_error: None,
        }
    }

    /// A pre-policy observation whose question is deliberately withheld. The
    /// identity triple is null on the wire; the bounded reason tells a reader
    /// that the query was stopped before policy (or had no usable question).
    fn withheld_decision(request: &Request, reason: &'static str) -> FinalDecision {
        let mut decision = FinalDecision::withheld(reason, request.src().ip());
        decision.protocol = protocol_label(request.protocol()).to_owned();
        decision.flags = FlagsDto {
            rd: request.metadata.recursion_desired,
            cd: request.metadata.checking_disabled,
            ra: request.metadata.recursion_available,
            ad: request.metadata.authentic_data,
        };
        // Keep the observed question internally so the legacy v1 wire can stay
        // exactly as it was. `into_event` still nulls the whole triple on v2.
        if let Ok(info) = request.request_info() {
            decision.name = info
                .query
                .original()
                .name()
                .to_string()
                .to_ascii_lowercase();
            decision.query_type = query_type_label(info.query.query_type())
                .unwrap_or("")
                .to_owned();
        }
        decision
    }

    /// Select operator-configured records for one exact owner and query type.
    /// A matching owner with no record of the queried type yields an empty
    /// answer set on purpose (NODATA); it never falls through to the catalog.
    /// CNAME records accompany A/AAAA questions, as they do for normal answers.
    fn rewrite_records<'a>(
        snapshot: &'a RuntimeSnapshot,
        qname: &Name,
        qtype: RecordType,
    ) -> Option<Vec<&'a RecordSpec>> {
        if snapshot.config.rewrites.is_empty() {
            return None;
        }
        let owner = qname.to_string().to_ascii_lowercase();
        let mut matched_owner = false;
        let mut selected = Vec::new();
        for record in &snapshot.config.rewrites {
            if !record.name().eq_ignore_ascii_case(&owner) {
                continue;
            }
            matched_owner = true;
            let applies = matches!(
                (qtype, record),
                (
                    RecordType::A,
                    RecordSpec::A { .. } | RecordSpec::Cname { .. }
                ) | (
                    RecordType::AAAA,
                    RecordSpec::Aaaa { .. } | RecordSpec::Cname { .. }
                ) | (RecordType::CNAME, RecordSpec::Cname { .. })
                    | (RecordType::ANY, _)
            );
            if applies {
                selected.push(record);
            }
        }
        matched_owner.then_some(selected)
    }

    /// Assemble one NoError response from typed records. Metadata comes from
    /// the request, so the transaction id and RD/CD flags match every other
    /// path, and the answer owner is always the ORIGINAL question name: a list
    /// rewrite may match a parent owner, but the client asked about `qname`.
    /// Both rewrite sources share this helper; every answer is still passed
    /// through alias, bogus-IP and IPv6 shaping below.
    fn records_message(
        request: &Request,
        qname: &Name,
        records: impl IntoIterator<Item = (u32, RData)>,
    ) -> Message {
        let mut metadata = Metadata::response_from_request(&request.metadata);
        metadata.response_code = ResponseCode::NoError;
        let mut message = Message::new(metadata.id, MessageType::Response, OpCode::Query);
        message.metadata = metadata;
        for (ttl, rdata) in records {
            message
                .answers
                .push(Record::from_rdata(qname.clone(), ttl, rdata));
        }
        message
    }

    /// Build a complete suppression response from a configured response code.
    /// Metadata comes from the request, so the original transaction id and
    /// RD/CD flags are preserved. Answer, authority and additional sections
    /// stay empty: no catalog record or upstream answer can leak here.
    fn suppression_message(request: &Request, code: ResponseCode) -> Message {
        let mut metadata = Metadata::response_from_request(&request.metadata);
        metadata.response_code = code;
        let mut message = Message::new(metadata.id, MessageType::Response, OpCode::Query);
        message.metadata = metadata;
        message
    }

    /// Explicit, bounded observation token for a configured suppression.
    /// Suppression is an answer source selected AFTER policy allowed the name;
    /// it is not a household or list denial, so `filter_blocked` remains false
    /// and `allow` keeps its existing policy-decision meaning. The distinct
    /// token is what separates it from an ordinary denial in final events.
    fn suppression_reason(code: SuppressionRcode) -> &'static str {
        match code {
            SuppressionRcode::NoError => "dnsrewrite_nodata",
            SuppressionRcode::NxDomain => "dnsrewrite_nxdomain",
            SuppressionRcode::Refused => "dnsrewrite_refused",
        }
    }

    /// Build a complete response for an operator exact rewrite without
    /// consulting the catalog or an upstream. Operator records carry their own
    /// validated TTL and a matched owner with no record of the query type is
    /// already an intentional empty answer set (NODATA).
    fn rewritten_message(request: &Request, qname: &Name, records: &[&RecordSpec]) -> Message {
        Self::records_message(
            request,
            qname,
            records.iter().map(|record| match record {
                RecordSpec::A { ttl, addr, .. } => (
                    *ttl,
                    RData::A(AData::from(
                        Ipv4Addr::from_str(addr).expect("validated rewrite A address"),
                    )),
                ),
                RecordSpec::Aaaa { ttl, addr, .. } => (
                    *ttl,
                    RData::AAAA(AaaaData::from(
                        Ipv6Addr::from_str(addr).expect("validated rewrite AAAA address"),
                    )),
                ),
                RecordSpec::Cname { ttl, target, .. } => (
                    *ttl,
                    RData::CNAME(CnameData(
                        Name::from_str(target).expect("validated rewrite CNAME target"),
                    )),
                ),
            }),
        )
    }

    /// Build a response from one shaped immutable list record set. Every
    /// distinct value keeps a fixed TTL of 60; a CNAME target is made fully
    /// qualified with Hickory's maintained name parser and is returned as an
    /// alias only, with no glue lookup or claim of a followed chain.
    fn list_rewrite_message(request: &Request, qname: &Name, records: &[DnsRewrite]) -> Message {
        let mut values = Vec::with_capacity(records.len());
        for record in records {
            let rdata = match &record.value {
                DnsRewriteValue::A(ip) => RData::A(AData::from(*ip)),
                DnsRewriteValue::Aaaa(ip) => RData::AAAA(AaaaData::from(*ip)),
                DnsRewriteValue::Cname(target) => {
                    let fqdn = if target.ends_with('.') {
                        target.clone()
                    } else {
                        format!("{target}.")
                    };
                    RData::CNAME(CnameData(
                        Name::from_str(&fqdn).expect("validated dnsrewrite CNAME target"),
                    ))
                }
                // The compiler keeps one verbatim character string (including
                // embedded spaces, quotes, backslashes and semicolons) and has
                // already rejected control characters and oversized values, so
                // Hickory's maintained TXT constructor accepts it unchanged.
                DnsRewriteValue::Txt(text) => {
                    RData::TXT(TXT::try_from(text.clone()).expect("validated dnsrewrite TXT value"))
                }
                // The compiler rejects an owner that mixes a suppression with
                // address records, and selection returns `Suppressed` instead
                // of a record set. Skip defensively rather than synthesize an
                // RR from a code that has no value.
                DnsRewriteValue::Suppression(_) => continue,
            };
            values.push((LIST_REWRITE_TTL, rdata));
        }
        Self::records_message(request, qname, values)
    }

    /// Build a complete SafeSearch answer from the official CNAME target. The
    /// A/AAAA glue is resolved through the Catalog-selected ZoneHandler (an
    /// upstream route or local zone); a bare, un-followed CNAME is never treated
    /// as a working SafeSearch answer. Failure to obtain usable bounded glue
    /// fails closed, and the resulting records still pass the alias, bogus-IP
    /// and IPv6 shaping checks below.
    async fn safe_search_message(
        snapshot: &RuntimeSnapshot,
        request: &Request,
        qname: &Name,
        target: &Name,
        qtype: RecordType,
    ) -> anyhow::Result<Message> {
        let mut metadata = Metadata::response_from_request(&request.metadata);
        metadata.response_code = ResponseCode::NoError;
        let mut message = Message::new(metadata.id, MessageType::Response, OpCode::Query);
        message.metadata = metadata;
        message.answers.push(Record::from_rdata(
            qname.clone(),
            SAFE_SEARCH_CNAME_TTL,
            RData::CNAME(CnameData(target.clone())),
        ));

        if matches!(qtype, RecordType::A | RecordType::AAAA | RecordType::ANY) {
            let types: &[RecordType] = match qtype {
                RecordType::A => &[RecordType::A],
                RecordType::AAAA => &[RecordType::AAAA],
                _ => &[RecordType::A, RecordType::AAAA],
            };
            for rtype in types {
                // One maintained Catalog longest-suffix selection, then the
                // selected ZoneHandler's own lookup. This is the same path a
                // normal forward query for the canonical target takes, so a
                // route (or an authoritative local zone) is honoured without a
                // resolver registry, a second suffix walk or a root fallback.
                for record in crate::upstream::lookup_target_records(
                    snapshot.catalog_for(request.src().ip()),
                    target,
                    *rtype,
                )
                .await?
                {
                    message.answers.push(record);
                }
            }
            let has_address = message
                .answers
                .iter()
                .any(|record| matches!(&record.data, RData::A(_) | RData::AAAA(_)));
            if !has_address || message.answers.len() > MAX_SAFE_SEARCH_ANSWERS {
                anyhow::bail!("no usable bounded address answer for SafeSearch target {target}");
            }
        }
        Ok(message)
    }

    /// Borrow the shared SVCB payload from either SVCB or HTTPS record data.
    fn svcb(data: &RData) -> Option<&SVCB> {
        match data {
            RData::SVCB(svcb) => Some(svcb),
            RData::HTTPS(https) => Some(&https.0),
            _ => None,
        }
    }

    /// Resolve the name an SVCB/HTTPS record effectively points at. AliasMode
    /// (priority 0) with a root target means the service is unavailable, so
    /// there is no name to evaluate. ServiceMode (priority > 0) with a root
    /// target uses the record owner; that owner is skipped only when it is the
    /// query name, which has already been evaluated. Non-root targets in both
    /// modes are evaluated as written.
    fn svcb_alias_target(svcb: &SVCB, owner: &Name, qname: &Name) -> Option<Name> {
        if svcb.svc_priority == 0 {
            if svcb.target_name.is_root() {
                None
            } else {
                Some(svcb.target_name.clone())
            }
        } else if svcb.target_name.is_root() {
            if *owner == *qname {
                None
            } else {
                Some(owner.clone())
            }
        } else {
            Some(svcb.target_name.clone())
        }
    }

    /// Inspect the answer records for an allowed alias that leads to a denied
    /// name. Explicit CNAME targets, A/AAAA owners other than the question
    /// name and SVCB/HTTPS targets are checked, so an alias cannot bypass
    /// policy. The failing alias decision is returned so the one emitted
    /// observation records the FINAL decision, not just the original question.
    fn denied_alias_target(
        snapshot: &RuntimeSnapshot,
        message: &Message,
        qname: &Name,
        source: IpAddr,
        qtype: RecordType,
    ) -> Option<AliasDenial> {
        for record in &message.answers {
            let target = match &record.data {
                RData::CNAME(target) => Some(target.0.clone()),
                RData::A(_) | RData::AAAA(_) if record.name != *qname => Some(record.name.clone()),
                data => Self::svcb(data)
                    .and_then(|svcb| Self::svcb_alias_target(svcb, &record.name, qname)),
            };
            if let Some(target) = target {
                let decision = snapshot.evaluator.evaluate_alias_with_filter(
                    source,
                    &target,
                    qtype,
                    snapshot.filter_for(source),
                );
                if !decision.allow {
                    return Some(AliasDenial {
                        target: target.to_string().to_ascii_lowercase(),
                        decision,
                    });
                }
            }
        }
        None
    }

    /// A response containing an address in one of the operator's compiled
    /// ranges becomes NXDOMAIN, including an address carried in an SVCB/HTTPS
    /// `Ipv4Hint` or `Ipv6Hint`. NXDOMAIN is emitted through `error_msg`, which
    /// emits no answer, authority or additional records, so nothing can leak.
    /// `bogus` is the immutable range list from the snapshot; no parsing,
    /// prefix arithmetic or second selector is done here. `IpNet::contains`
    /// keeps address families distinct (a mapped IPv6 address is IPv6 here).
    fn bogus_nxdomain_target(message: &Message, bogus: &[IpNet]) -> Option<String> {
        for section in [&message.answers, &message.authorities, &message.additionals] {
            for record in section {
                let candidate = match &record.data {
                    RData::A(data) => {
                        let ip = IpAddr::V4(data.0);
                        bogus.iter().any(|net| net.contains(&ip)).then_some(ip)
                    }
                    RData::AAAA(data) => {
                        let ip = IpAddr::V6(data.0);
                        bogus.iter().any(|net| net.contains(&ip)).then_some(ip)
                    }
                    data => Self::svcb(data).and_then(|svcb| {
                        svcb.svc_params.iter().find_map(|(_, value)| match value {
                            SvcParamValue::Ipv4Hint(IpHint(ips)) => ips
                                .iter()
                                .map(|ip| IpAddr::V4(ip.0))
                                .find(|ip| bogus.iter().any(|net| net.contains(ip))),
                            SvcParamValue::Ipv6Hint(IpHint(ips)) => ips
                                .iter()
                                .map(|ip| IpAddr::V6(ip.0))
                                .find(|ip| bogus.iter().any(|net| net.contains(ip))),
                            _ => None,
                        })
                    }),
                };
                if let Some(ip) = candidate {
                    return Some(format!("{} -> {ip}", record.name));
                }
            }
        }
        None
    }

    /// Remove `ipv6hint` from one SVCB/HTTPS payload, rebuilding it with the
    /// pinned typed constructor. Owner, TTL, SvcPriority, TargetName and every
    /// unrelated SvcParam (including private-use/unknown keys) are kept exactly
    /// as received. When `mandatory` lists `ipv6hint`, that key is also removed
    /// from the mandatory list so the record stays self-consistent; an empty
    /// mandatory list is dropped entirely, because Hickory refuses to encode
    /// one. No arbitrary key or value is rewritten.
    fn strip_ipv6_hint_payload(svcb: &SVCB) -> Option<SVCB> {
        let mut changed = false;
        let mut params = Vec::with_capacity(svcb.svc_params.len());
        for (key, value) in &svcb.svc_params {
            match (key, value) {
                (SvcParamKey::Ipv6Hint, _) => changed = true,
                (SvcParamKey::Mandatory, SvcParamValue::Mandatory(mandatory)) => {
                    let mut keys = mandatory.0.clone();
                    keys.retain(|item| *item != SvcParamKey::Ipv6Hint);
                    if keys.len() == mandatory.0.len() {
                        params.push((*key, value.clone()));
                    } else if !keys.is_empty() {
                        changed = true;
                        params.push((*key, SvcParamValue::Mandatory(Mandatory(keys))));
                    } else {
                        changed = true;
                    }
                }
                _ => params.push((*key, value.clone())),
            }
        }
        changed.then(|| SVCB::new(svcb.svc_priority, svcb.target_name.clone(), params))
    }

    /// Apply hint stripping to one SVCB or HTTPS record in place, preserving
    /// the RData variant and the enclosing record's owner, class and TTL.
    fn strip_ipv6_hint_data(data: &RData) -> Option<RData> {
        let stripped = Self::strip_ipv6_hint_payload(Self::svcb(data)?)?;
        Some(match data {
            RData::SVCB(_) => RData::SVCB(stripped),
            RData::HTTPS(_) => RData::HTTPS(HTTPS(stripped)),
            _ => return None,
        })
    }

    /// Remove AAAA data from every section, including CNAME glue in the
    /// additional section and IPv6 authority records, and strip `ipv6hint`
    /// from SVCB/HTTPS records in those same sections. Bogus-IP shaping has
    /// already run before this point, so a banned hint cannot hide behind the
    /// strip. Alias/root evaluation, policy denial and all other record types
    /// are untouched.
    fn strip_ipv6_records(message: &mut Message) {
        for section in [
            &mut message.answers,
            &mut message.authorities,
            &mut message.additionals,
        ] {
            section.retain(|record| !matches!(&record.data, RData::AAAA(_)));
            for record in section.iter_mut() {
                if let Some(data) = Self::strip_ipv6_hint_data(&record.data) {
                    record.data = data;
                }
            }
        }
    }

    async fn send_denied<R: ResponseHandler>(
        snapshot: &RuntimeSnapshot,
        request: &Request,
        handle: &mut R,
        qname: &Name,
        qtype: RecordType,
        decision: &mut Option<FinalDecision>,
    ) -> ResponseInfo {
        if let Some((v4, v6, ttl)) = snapshot.deny.sinkhole() {
            let mut answers: Vec<Record> = Vec::new();
            match qtype {
                RecordType::A => {
                    if let Some(ip) = v4 {
                        answers.push(Record::from_rdata(
                            qname.clone(),
                            ttl,
                            RData::A(AData::from(ip)),
                        ));
                    }
                }
                RecordType::AAAA => {
                    if let Some(ip) = v6 {
                        answers.push(Record::from_rdata(
                            qname.clone(),
                            ttl,
                            RData::AAAA(AaaaData::from(ip)),
                        ));
                    }
                }
                RecordType::ANY => {
                    if let Some(ip) = v4 {
                        answers.push(Record::from_rdata(
                            qname.clone(),
                            ttl,
                            RData::A(AData::from(ip)),
                        ));
                    }
                    if let Some(ip) = v6 {
                        answers.push(Record::from_rdata(
                            qname.clone(),
                            ttl,
                            RData::AAAA(AaaaData::from(ip)),
                        ));
                    }
                }
                // Other query types have no configured sinkhole address.
                _ => {}
            }
            if !answers.is_empty() {
                // Derive from the request so RD/CD and the other copied flags
                // match the NXDOMAIN/REFUSED paths, which use `error_msg`.
                let mut metadata = Metadata::response_from_request(&request.metadata);
                metadata.response_code = ResponseCode::NoError;
                let edns = response_edns(request);
                let response = MessageResponseBuilder::new(&request.queries, edns.as_ref()).build(
                    metadata,
                    answers.iter(),
                    std::iter::empty::<&Record>(),
                    std::iter::empty::<&Record>(),
                    std::iter::empty::<&Record>(),
                );
                return match handle.send_response(response).await {
                    Ok(info) => {
                        record_response(decision, &info, None);
                        info
                    }
                    Err(error) => {
                        warn!(%error, "failed to send denial");
                        record_failure(decision, "send_failed", "send_failed");
                        error_response(request, ResponseCode::ServFail)
                    }
                };
            }
        }

        let code = match snapshot.deny {
            DenyConfig::Refused => ResponseCode::Refused,
            _ => ResponseCode::NXDomain,
        };
        send_error_observed(request, handle, code, decision, None).await
    }

    async fn send_allowed<R: ResponseHandler>(
        &self,
        request: &Request,
        handle: &mut R,
        message: Message,
    ) -> Result<ResponseInfo, NetError> {
        // The maintained builder and the real send live in `send_allowed_raw`;
        // duplicating the response here only created an unused binding.
        send_allowed_raw(request, handle, message).await
    }
}

/// The failing alias and the policy/filter decision that denied it.
struct AliasDenial {
    target: String,
    decision: DecisionView,
}

/// Emits exactly one observation when the request leaves the handler, on every
/// terminal path (direct deny, catalog failure, alias deny, shaping deny and
/// allow). Dropping is synchronous and bounded, so it cannot block a response.
struct EventGuard {
    queue: Option<Arc<EventQueue>>,
    decision: Option<FinalDecision>,
}

impl Drop for EventGuard {
    fn drop(&mut self) {
        let Some(mut decision) = self.decision.take() else {
            return;
        };
        note_coverage(&self.queue, &decision);
        let Some(queue) = self.queue.as_ref() else {
            return;
        };
        let extended = queue.extended_visibility();
        // v1 has a closed shape: it cannot carry a null identity triple or
        // any of the four additive fields. Those observations are still
        // counted above, never fabricated into a fake domain or ALLOW.
        // v1 keeps its original closed shape: a pre-policy observation was
        // recorded as an ordinary deny with the observed question. v2 is the
        // only wire that withholds the triple. Malformed/non-query rows have no
        // name even internally and are counted invalid here, never fabricated.
        if !extended && decision.is_withheld() {
            decision.allow = Some(false);
        }
        if !extended && decision.reason_code == "safe_search_upstream_failure" {
            // v1 had one decision field and could not express "policy allowed,
            // answer SERVFAIL". Restore its legacy deny shape here only; v2
            // keeps the truthful policy decision plus the actual error.
            decision.allow = Some(false);
        }
        match decision.into_event() {
            Ok(mut event) => {
                if !extended {
                    event.client_addr = None;
                    event.response_rcode = None;
                    event.response_outcome = None;
                    event.response_error = None;
                }
                queue.push(event);
            }
            Err(_) => queue.note_invalid(),
        }
    }
}

#[async_trait]
impl RequestHandler for FilteringHandler {
    async fn handle_request<R: ResponseHandler, T: Time>(
        &self,
        request: &Request,
        mut response_handle: R,
    ) -> ResponseInfo {
        // Clone one whole version, then release the lock before any I/O.
        let snapshot = {
            self.current
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        };
        let events = if snapshot
            .config
            .dns_settings_for(request.src().ip())
            .is_some_and(|settings| !settings.log_queries)
        {
            None
        } else {
            self.events.clone()
        };
        // Nonce detection runs BEFORE every early branch, including BADVERS,
        // malformed handling and admission. A private verification query is
        // excluded from the journal entirely (no name, no proof, no event);
        // only this bounded counter records that it was withheld.
        let controlled_before = request
            .request_info()
            .ok()
            .map(|info| {
                crate::verification::is_controlled_qname(
                    &info
                        .query
                        .original()
                        .name()
                        .to_string()
                        .to_ascii_lowercase(),
                )
            })
            .unwrap_or(false);
        if controlled_before {
            if let Some(queue) = &events {
                queue.note_nonce_excluded();
            }
        }

        // Negotiate before admission, policy or synthetic answers can bypass
        // the catalog's version check. Parser failures never reach this handler.
        if request.edns.as_ref().is_some_and(|edns| edns.version() > 0) {
            if controlled_before {
                return send_error(request, &mut response_handle, ResponseCode::BADVERS).await;
            }
            // BADVERS is pre-policy: the question is withheld and no ALLOW is
            // fabricated. The actual BADVERS response is still journaled.
            let badvers = Self::withheld_decision(request, "badvers");
            let mut guard = EventGuard {
                queue: events.clone(),
                decision: Some(badvers),
            };
            return send_error_observed(
                request,
                &mut response_handle,
                ResponseCode::BADVERS,
                &mut guard.decision,
                None,
            )
            .await;
        }
        // Malformed / non-query messages go through the catalog's own error
        // paths, so its wire behaviour stays authoritative. The observation
        // carries only bounded metadata and the catalog's ACTUAL RCODE; no
        // question name or policy decision is invented.
        let Ok(info) = request.request_info() else {
            let decision = Self::withheld_decision(request, "malformed");
            let mut guard = EventGuard {
                queue: events.clone(),
                decision: Some(decision),
            };
            let response_info = snapshot
                .catalog_for(request.src().ip())
                .handle_request::<R, T>(request, response_handle)
                .await;
            record_response(&mut guard.decision, &response_info, Some("not_processed"));
            return response_info;
        };
        if info.metadata.message_type != MessageType::Query
            || info.metadata.op_code != OpCode::Query
        {
            let decision = Self::withheld_decision(request, "non_query");
            let mut guard = EventGuard {
                queue: events.clone(),
                decision: Some(decision),
            };
            let response_info = snapshot
                .catalog_for(request.src().ip())
                .handle_request::<R, T>(request, response_handle)
                .await;
            record_response(&mut guard.decision, &response_info, Some("not_processed"));
            return response_info;
        }

        let source = request.src().ip();
        let qname = info.query.original().name().clone();
        let qtype = info.query.query_type();

        // Operator-local admission runs before policy. No revision, device or
        // filter conclusion is evaluated here, so the single observation for
        // this refusal carries none of that evidence.
        if !snapshot.client_access.permits(source) {
            if controlled_before {
                return send_error(request, &mut response_handle, ResponseCode::Refused).await;
            }
            let refused = Self::withheld_decision(request, "client_access_denied");
            let mut guard = EventGuard {
                queue: events.clone(),
                decision: Some(refused),
            };
            return send_error_observed(
                request,
                &mut response_handle,
                ResponseCode::Refused,
                &mut guard.decision,
                None,
            )
            .await;
        }
        if let Some(denial) = self.check_admission(source, &snapshot.admission) {
            if controlled_before {
                // Consume the same gate but never export a private nonce.
                return send_error(request, &mut response_handle, ResponseCode::Refused).await;
            }
            let refused = Self::withheld_decision(request, denial.event_code());
            let mut guard = EventGuard {
                queue: events.clone(),
                decision: Some(refused),
            };
            return send_error_observed(
                request,
                &mut response_handle,
                ResponseCode::Refused,
                &mut guard.decision,
                None,
            )
            .await;
        }

        // Exact private nonce branch. EDNS negotiation, parse errors, opcode
        // checks and admission have already run. This is BEFORE policy, any
        // rewrite and every upstream/cache path. A recognized name in the
        // private nonce namespace that is unknown, registered on a different
        // transport, expired or stale after a snapshot reload is REFUSED
        // LOCALLY: it never reaches policy debugging, EventGuard export or an
        // upstream. Only an exact, live, current-identity TXT question is
        // answered with the one-time proof.
        let needle = qname.to_string().to_ascii_lowercase();
        if crate::verification::is_controlled_qname(&needle) {
            let now = Utc::now();
            let candidate = Transport::from_hickory(info.protocol).and_then(|transport| {
                self.challenges
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .candidate(&needle, transport, now)
            });
            if let Some(candidate) = candidate {
                if candidate.matches(&Self::live_identity(&snapshot), now) {
                    if qtype == RecordType::TXT {
                        return self
                            .answer_challenge(request, &mut response_handle, &qname, &candidate)
                            .await;
                    }
                    // A registered name with the wrong type gets an explicit
                    // empty refusal. No proof, no upstream, no observation.
                    return send_error(request, &mut response_handle, ResponseCode::Refused).await;
                }
            }
            // Recognized but not answerable: local refusal only.
            return send_error(request, &mut response_handle, ResponseCode::Refused).await;
        }

        let decision = snapshot.evaluator.evaluate_with_filter(
            source,
            &qname,
            qtype,
            snapshot.filter_for(source),
        );
        debug!(
            %qname,
            revision = decision.policy_revision,
            reason = %decision.reason_code,
            allow = decision.allow,
            filter_blocked = decision.filter_blocked,
            filter_source = decision.filter_source_id.as_deref().unwrap_or("none"),
            filter_rule = decision.filter_rule.as_deref().unwrap_or("none"),
            "policy decision"
        );

        // ONE observation per query. The guard is armed before any terminal
        // return and is finalised on drop, including the alias/shaping paths
        // below. Its data is what the worker actually decided, not an inferred
        // person or a claimed enforcement receipt.
        let mut base = Self::base_decision(request, &qname, qtype, info.protocol);
        base.device_id = snapshot.config.device_for(source).0;
        base.allow = Some(decision.allow);
        base.reason_code = decision.reason_code.clone();
        base.policy_revision = Some(decision.policy_revision);
        base.applied_rule = decision.applied_rule.clone();
        base.filter_blocked = decision.filter_blocked;
        base.filter_source_id = decision.filter_source_id.clone();
        base.filter_source_kind = decision.filter_source_kind.clone();
        let mut guard = EventGuard {
            queue: events.clone(),
            decision: Some(base),
        };
        if !decision.allow {
            return Self::send_denied(
                &snapshot,
                request,
                &mut response_handle,
                &qname,
                qtype,
                &mut guard.decision,
            )
            .await;
        }

        // An exact rewrite is answered from the immutable snapshot itself. It
        // never reaches an upstream, so it cannot be defeated by an outage or
        // enriched with data the operator did not configure. The policy
        // decision above still gates every rewrite unconditionally. SafeSearch
        // is the one deliberate exception that resolves an official target
        // through the configured upstream before answering.
        // SafeSearch is resolved per source from this one frozen snapshot: an
        // explicit device override replaces the global default, so the same
        // query can take a different provider path from different clients.
        // The device and the policy both come from the same selection rule.
        // Canonical targets are never themselves selected, and non-address
        // query types fall through to the catalog, so no rewrite loop exists.
        let safe_target = crate::safe_search::target_for(
            snapshot.config.effective_safe_search(source),
            &qname,
            qtype,
        )
        .map(|target| Name::from_str(target).expect("validated SafeSearch target"));
        // Immutable list rewrites are the last answer source. The one decision
        // above must have found NoMatch: a household/unknown-device deny, an
        // important or ordinary block and a list-layer exception have all
        // already won, and an exception never becomes a household allow. The
        // selection comes from the compiled snapshot, never a source re-read.
        let list_rewrite = if matches!(&decision.filter_outcome, Some(FilterOutcome::NoMatch)) {
            snapshot.filter.select_dns_rewrite(&qname)
        } else {
            None
        };
        let message = if let Some(target) = safe_target.as_ref() {
            // SafeSearch wins over a plain exact rewrite on the same selected
            // owner: an enabled opt-in must always produce resolved glue, not
            // the un-followed CNAME an exact rewrite alone would return.
            match Self::safe_search_message(&snapshot, request, &qname, target, qtype).await {
                Ok(message) => message,
                Err(error) => {
                    warn!(%error, %qname, "SafeSearch answer could not be resolved");
                    if let Some(final_decision) = guard.decision.as_mut() {
                        // The policy ACTUALLY allowed this query. The upstream
                        // failure is an answer fact (SERVFAIL), not a policy
                        // denial: keep `allow` truthful in v2. The guard below
                        // restores the legacy v1 decision shape when needed.
                        final_decision.reason_code = "safe_search_upstream_failure".to_owned();
                    }
                    return send_error_observed(
                        request,
                        &mut response_handle,
                        ResponseCode::ServFail,
                        &mut guard.decision,
                        None,
                    )
                    .await;
                }
            }
        } else if let Some(records) = Self::rewrite_records(&snapshot, &qname, qtype) {
            // An operator owner wins over a list owner even when it has no
            // record for this query type: that is an intentional NODATA.
            Self::rewritten_message(request, &qname, &records)
        } else if let Some(selection) = list_rewrite {
            match selection.records_for(qtype) {
                DnsRewriteRecords::Matched(records) => {
                    debug!(
                        %qname,
                        owner = %selection.owner,
                        count = records.len(),
                        "immutable list dnsrewrite answer"
                    );
                    // Raw provenance stays a truthful local debug trace. It is
                    // not a block and is never written into block-only
                    // observation or wire fields.
                    for record in &records {
                        debug!(
                            %qname,
                            owner = %selection.owner,
                            source = %record.evidence.source_id,
                            line = record.line,
                            rule = record.evidence.rule.as_deref().unwrap_or("none"),
                            "list dnsrewrite record provenance"
                        );
                    }
                    Self::list_rewrite_message(request, &qname, &records)
                }
                // The owner matched but has no record of this type. Return an
                // explicit NoError empty answer set; never fall through to the
                // catalog or upstream for an owner the list claimed.
                DnsRewriteRecords::MatchedEmpty => {
                    debug!(%qname, owner = %selection.owner, "immutable list dnsrewrite NODATA");
                    Self::records_message(request, &qname, std::iter::empty::<(u32, RData)>())
                }
                // A configured suppression owns the whole response. It carries
                // the configured header code and no records at all, so nothing
                // reaches an upstream and no catalog answer can leak through.
                // The final observation keeps `allow`/`filter_blocked` from the
                // policy decision and records only the explicit reason token.
                DnsRewriteRecords::Suppressed(code) => {
                    let header = match code {
                        SuppressionRcode::NoError => ResponseCode::NoError,
                        SuppressionRcode::NxDomain => ResponseCode::NXDomain,
                        SuppressionRcode::Refused => ResponseCode::Refused,
                    };
                    debug!(
                        %qname,
                        owner = %selection.owner,
                        ?header,
                        "immutable list dnsrewrite suppression"
                    );
                    if let Some(final_decision) = guard.decision.as_mut() {
                        final_decision.reason_code = Self::suppression_reason(code).to_owned();
                    }
                    Self::suppression_message(request, header)
                }
            }
        } else {
            // The explicit ANY guard is an admission refusal, not a policy
            // denial. It runs only after policy and synthetic rewrites/suppressions, so list rewrites, suppressions, sinkhole denials and
            // SafeSearch ANY answers keep their existing behaviour. The policy
            // evidence already on the guard was really evaluated and stays.
            if snapshot.admission.any_guard(source, qtype) {
                if let Some(final_decision) = guard.decision.as_mut() {
                    final_decision.allow = Some(false);
                    final_decision.reason_code = AdmissionDenial::AnyGuard.event_code().to_owned();
                }
                return send_error_observed(
                    request,
                    &mut response_handle,
                    ResponseCode::Refused,
                    &mut guard.decision,
                    None,
                )
                .await;
            }
            let capture = CaptureHandler::default();
            let _catalog_info = snapshot
                .catalog_for(request.src().ip())
                .handle_request::<CaptureHandler, T>(request, capture.clone())
                .await;
            let Some(bytes) = capture
                .encoded
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take()
            else {
                // The maintained encoder is the only source of truth here: no
                // response was produced, so no RCODE may be claimed.
                let (outcome, error) = if capture.encode_failed.load(Ordering::Relaxed) {
                    ("encode_failed", "encode_failed")
                } else {
                    ("no_response", "no_response")
                };
                warn!("catalog produced no response for an allowed query");
                let info = send_error(request, &mut response_handle, ResponseCode::ServFail).await;
                record_failure(&mut guard.decision, outcome, error);
                return info;
            };
            match Message::from_vec(&bytes) {
                Ok(message) => message,
                Err(error) => {
                    warn!(%error, "could not inspect catalog response");
                    let info =
                        send_error(request, &mut response_handle, ResponseCode::ServFail).await;
                    // Closed DTO/0099 pair: a no-response outcome carries the
                    // matching static error code. No invented RCODE is claimed.
                    record_failure(&mut guard.decision, "no_response", "no_response");
                    return info;
                }
            }
        };
        if let Some(alias) = Self::denied_alias_target(&snapshot, &message, &qname, source, qtype) {
            debug!(%qname, target = %alias.target, "denied via alias chain");
            if let Some(final_decision) = guard.decision.as_mut() {
                final_decision.allow = Some(false);
                final_decision.denied_alias_target = Some(alias.target);
                final_decision.reason_code = alias.decision.reason_code;
                final_decision.policy_revision = Some(alias.decision.policy_revision);
                final_decision.filter_blocked |= alias.decision.filter_blocked;
                if let Some(id) = alias.decision.filter_source_id {
                    final_decision.filter_source_id = Some(id);
                }
                if let Some(kind) = alias.decision.filter_source_kind {
                    final_decision.filter_source_kind = Some(kind);
                }
            }
            return Self::send_denied(
                &snapshot,
                request,
                &mut response_handle,
                &qname,
                qtype,
                &mut guard.decision,
            )
            .await;
        }

        // Response shaping runs on EVERY answer, cached or freshly resolved.
        // Policy/filter evaluation already happened above, so a cache hit can
        // never bypass denial. Bogus-NXDOMAIN is checked before IPv6 stripping
        // so a configured IPv6 address cannot be hidden by the other setting.
        let cache_settings = &snapshot.config.cache;
        if let Some(evidence) = Self::bogus_nxdomain_target(&message, &snapshot.bogus_ranges) {
            debug!(%qname, %evidence, "bogus answer IP -> NXDOMAIN");
            if let Some(final_decision) = guard.decision.as_mut() {
                final_decision.allow = Some(false);
                final_decision.reason_code = "bogus_answer_ip".to_owned();
            }
            // `error_msg` preserves the request's RD/CD metadata and emits an
            // empty answer/authority/additional set.
            return send_error_observed(
                request,
                &mut response_handle,
                ResponseCode::NXDomain,
                &mut guard.decision,
                None,
            )
            .await;
        }
        let mut message = message;
        if cache_settings.disable_ipv6 {
            Self::strip_ipv6_records(&mut message);
            message.metadata.authentic_data = false; // Shaped answers are not the validated RRset.
        }

        send_allowed_observed(request, &mut response_handle, message, &mut guard.decision).await
    }
}

/// Record the ACTUAL maintained response. Policy fields are never touched:
/// the chosen policy and the answer actually sent are separate facts. A policy
/// allow can still end in SERVFAIL; that is `error`, not a fake `denied`.
fn record_response(
    decision: &mut Option<FinalDecision>,
    info: &ResponseInfo,
    outcome_override: Option<&'static str>,
) {
    let Some(decision) = decision.as_mut() else {
        return;
    };
    let outcome = outcome_override.unwrap_or_else(|| {
        match (decision.allow, info.response_code) {
            (Some(true), ResponseCode::NoError) => "answered",
            (Some(true), _) => "error",
            // Pre-policy refusals (BADVERS/admission) were really answered with
            // a refusal, but no policy decision was made.
            (Some(false), _) | (None, _) => "denied",
        }
    });
    decision.response_rcode = Some(u16::from(info.response_code));
    decision.response_outcome = Some(outcome.to_owned());
}

/// Record an actual failure. No RCODE is claimed when nothing was encoded or
/// sent; only the static, bounded failure code is evidence.
fn record_failure(
    decision: &mut Option<FinalDecision>,
    outcome: &'static str,
    error: &'static str,
) {
    let Some(decision) = decision.as_mut() else {
        return;
    };
    decision.record_failure(outcome, error);
}

/// The maintained response builder + real `ResponseHandler` seam. No wire
/// bytes are authored here.
async fn send_allowed_raw<R: ResponseHandler>(
    request: &Request,
    handle: &mut R,
    message: Message,
) -> Result<ResponseInfo, NetError> {
    let edns = response_edns(request);
    let response = MessageResponseBuilder::new(&request.queries, edns.as_ref()).build(
        message.metadata,
        message.answers.iter(),
        message.authorities.iter(),
        std::iter::empty::<&Record>(),
        message.additionals.iter(),
    );
    handle.send_response(response).await
}

async fn send_allowed_observed<R: ResponseHandler>(
    request: &Request,
    handle: &mut R,
    message: Message,
    decision: &mut Option<FinalDecision>,
) -> ResponseInfo {
    match send_allowed_raw(request, handle, message).await {
        Ok(info) => {
            record_response(decision, &info, None);
            info
        }
        Err(error) => {
            warn!(%error, "failed to send allowed response");
            record_failure(decision, "send_failed", "send_failed");
            error_response(request, ResponseCode::ServFail)
        }
    }
}

async fn send_error_raw<R: ResponseHandler>(
    request: &Request,
    handle: &mut R,
    code: ResponseCode,
) -> Result<ResponseInfo, NetError> {
    let edns = response_edns(request);
    let response = MessageResponseBuilder::new(&request.queries, edns.as_ref())
        .error_msg(&request.metadata, code);
    handle.send_response(response).await
}

async fn send_error_observed<R: ResponseHandler>(
    request: &Request,
    handle: &mut R,
    code: ResponseCode,
    decision: &mut Option<FinalDecision>,
    outcome_override: Option<&'static str>,
) -> ResponseInfo {
    match send_error_raw(request, handle, code).await {
        Ok(info) => {
            record_response(decision, &info, outcome_override);
            info
        }
        Err(error) => {
            warn!(%error, "failed to send error response");
            record_failure(decision, "send_failed", "send_failed");
            error_response(request, code)
        }
    }
}

/// Count a bounded coverage diagnostic for one observation. Never logs a
/// domain, an address or any other query content.
fn note_coverage(queue: &Option<Arc<EventQueue>>, decision: &FinalDecision) {
    let Some(queue) = queue else {
        return;
    };
    match decision.reason_code.as_str() {
        "badvers" => queue.note_badvers(),
        "malformed" => queue.note_malformed(),
        "non_query" => queue.note_non_query(),
        "client_access_denied" | "admission_limited" | "admission_full" | "admission_any_guard" => {
            queue.note_admission_denied()
        }
        _ => {}
    }
    if decision.response_error.is_some()
        || matches!(
            decision.response_outcome.as_deref(),
            Some("send_failed" | "encode_failed" | "no_response")
        )
    {
        queue.note_response_failure();
    }
}

fn error_response(request: &Request, code: ResponseCode) -> ResponseInfo {
    let mut metadata = Metadata::response_from_request(&request.metadata);
    metadata.response_code = code;
    ResponseInfo::from(hickory_server::proto::op::Header {
        metadata,
        counts: hickory_server::proto::op::HeaderCounts::default(),
    })
}

/// Build fresh response-only EDNS metadata through the maintained message API.
/// The response is not an echo of the request OPT: it advertises version 0,
/// leaves the reserved Z bits at zero and carries no client options. Only the
/// DO bit is copied (RFC 3225 response contract); that makes no DNSSEC
/// validation or AD assurance claim. The maintained encoder owns the extended
/// RCODE, counts and truncation.
fn response_edns(request: &Request) -> Option<Edns> {
    request.edns.as_ref().map(|request_edns| {
        // `Edns::new()` starts with empty options, zero reserved flags and a
        // default payload; we fill in only the three response fields below.
        let mut edns = Edns::new();
        // Advertise the version we support, never the unsupported request one.
        edns.set_version(0);
        // Copy ONLY DO; do not copy the full EdnsFlags (which would also carry
        // reserved Z bits) and do not copy the request's extended RCODE.
        edns.set_dnssec_ok(request_edns.flags().dnssec_ok);
        // Retain the existing clamp: values below 512 are treated as 512
        // (RFC 6891 section 6.2.3).
        edns.set_max_payload(request_edns.max_payload());
        edns
    })
}

async fn send_error<R: ResponseHandler>(
    request: &Request,
    handle: &mut R,
    code: ResponseCode,
) -> ResponseInfo {
    let edns = response_edns(request);
    let response = MessageResponseBuilder::new(&request.queries, edns.as_ref())
        .error_msg(&request.metadata, code);
    match handle.send_response(response).await {
        Ok(info) => info,
        Err(error) => {
            warn!(%error, "failed to send error response");
            error_response(request, code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::rr::rdata::svcb::SvcParamKey;
    use hickory_server::proto::rr::rdata::svcb::{Alpn, EchConfigList, Unknown};
    use hickory_server::proto::rr::rdata::HTTPS;
    use std::str::FromStr;

    async fn clocked_handler_response(
        handler: &FilteringHandler,
        protocol: hickory_server::net::xfer::Protocol,
        version: u8,
        do_bit: bool,
    ) -> Message {
        use hickory_server::net::runtime::TokioTime;
        use hickory_server::proto::op::Query;
        use hickory_server::proto::rr::rdata::opt::EdnsOption;
        let mut message = Message::new(0x4a21, MessageType::Query, OpCode::Query);
        message.metadata.recursion_desired = true;
        message.metadata.checking_disabled = true;
        message.add_query(Query::query(
            Name::from_str("clock.test.").unwrap(),
            RecordType::A,
        ));
        let mut edns = Edns::new();
        edns.set_version(version);
        edns.set_dnssec_ok(do_bit);
        edns.flags_mut().z = 0x7fff;
        edns.set_max_payload(1232);
        edns.options_mut()
            .insert(EdnsOption::Unknown(65_200, vec![1, 2]));
        message.set_edns(edns);
        let request = Request::from_bytes(
            message.to_vec().unwrap(),
            "127.0.0.2:53000".parse().unwrap(),
            protocol,
        )
        .unwrap();
        let capture = CaptureHandler::default();
        handler
            .handle_request::<_, TokioTime>(&request, capture.clone())
            .await;
        let encoded = capture
            .encoded
            .lock()
            .unwrap()
            .take()
            .expect("handler produced no response");
        let response = Message::from_vec(&encoded).unwrap();
        assert_eq!(response.id, message.id);
        assert_eq!(response.queries, message.queries);
        assert_eq!(response.message_type, MessageType::Response);
        assert!(response.recursion_desired && response.checking_disabled);
        let edns = response.edns.as_ref().expect("handler response lost OPT");
        assert_eq!(edns.version(), 0);
        assert_eq!(edns.flags().z, 0);
        assert_eq!(edns.flags().dnssec_ok, do_bit);
        assert!(edns.options().as_ref().is_empty());
        assert_eq!(edns.max_payload(), 1232);
        response
    }

    #[tokio::test]
    async fn frozen_clock_badvers_preserves_admission_token_refusal_and_refill() {
        use crate::admission::FakeClock;
        use crate::config::Config;
        use crate::observe::ObservationLog;
        use crate::runtime::{build_snapshot, BundleState};
        use hickory_server::net::xfer::Protocol;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::RwLock;
        use std::time::Duration;

        // Only local rewrite data: building this snapshot or dispatching the
        // real handler cannot contact an upstream. No listener is created.
        let config = Config::parse(br#"{
            "household_id":"11111111-2222-3333-4444-555555555555",
            "policy_revision":1,
            "profiles":{"adult":[{"effect":"allow","match":{"type":"suffix","value":"test"}}],"restricted":[]},
            "default_device_profile":"restricted",
            "devices":[{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","label":"Clock fixture","default_profile":"adult","source_ips":["127.0.0.2"]}],
            "rewrites":[{"type":"a","name":"clock.test.","ttl":30,"addr":"192.0.2.40"}],
            "admission":{"enabled":true,"queries_per_second":1,"burst":1,"prefix_v4":32}
        }"#).unwrap();
        for protocol in [Protocol::Udp, Protocol::Tcp] {
            for do_bit in [false, true] {
                let observations = ObservationLog::default();
                let snapshot = build_snapshot(
                    config.clone(),
                    config.policy_at(Utc::now()),
                    observations.clone(),
                    crate::filter::empty_filter(),
                    None,
                    BundleState {
                        generation: 1,
                        policy_highwater: 1,
                        filter_generation: 0,
                        filter_identity: String::new(),
                    },
                    None,
                )
                .unwrap();
                let clock = FakeClock(Arc::new(AtomicU64::new(0)));
                let admission = Arc::new(Admission::with_clock(&config.admission, clock.clone()));
                let mut handler = FilteringHandler::with_events(
                    Arc::new(RwLock::new(snapshot)),
                    None,
                    Arc::new(RwLock::new(crate::verification::ChallengeRegistry::new())),
                );
                handler.test_admission_check =
                    Some(Arc::new(move |source| admission.check(source)));

                let unsupported = clocked_handler_response(&handler, protocol, 1, do_bit).await;
                assert_eq!(u16::from(unsupported.response_code), 16);
                assert!(unsupported.answers.is_empty());
                assert_eq!(unsupported.edns.as_ref().unwrap().rcode_high(), 1);
                assert!(
                    observations.snapshot().is_empty(),
                    "BADVERS evaluated policy"
                );
                let allowed = clocked_handler_response(&handler, protocol, 0, do_bit).await;
                assert_eq!(allowed.response_code, ResponseCode::NoError);
                assert!(
                    !allowed.answers.is_empty(),
                    "BADVERS consumed the initial token"
                );

                let observed_before = observations.snapshot();
                let unsupported = clocked_handler_response(&handler, protocol, 255, !do_bit).await;
                assert_eq!(u16::from(unsupported.response_code), 16);
                assert_eq!(observations.snapshot(), observed_before);
                for refused_do in [false, true] {
                    let refused = clocked_handler_response(&handler, protocol, 0, refused_do).await;
                    assert_eq!(refused.response_code, ResponseCode::Refused);
                    assert!(refused.answers.is_empty());
                    assert_eq!(refused.edns.as_ref().unwrap().rcode_high(), 0);
                }
                // A frozen clock rules out scheduling-dependent refills. Show
                // both sides of the SAME maintained one-second refill boundary.
                clock.0.store(
                    Duration::from_millis(999).as_nanos() as u64,
                    Ordering::SeqCst,
                );
                let before_refill = clocked_handler_response(&handler, protocol, 0, do_bit).await;
                assert_eq!(before_refill.response_code, ResponseCode::Refused);
                clock
                    .0
                    .store(Duration::from_secs(1).as_nanos() as u64, Ordering::SeqCst);
                let refilled = clocked_handler_response(&handler, protocol, 0, do_bit).await;
                assert_eq!(refilled.response_code, ResponseCode::NoError);
                assert!(!refilled.answers.is_empty());
                let spent = clocked_handler_response(&handler, protocol, 0, !do_bit).await;
                assert_eq!(spent.response_code, ResponseCode::Refused);
            }
        }
    }

    fn hint_record(owner: &Name, v4: &[Ipv4Addr], v6: &[Ipv6Addr]) -> Record {
        let mut params = Vec::new();
        if !v4.is_empty() {
            params.push((
                SvcParamKey::Ipv4Hint,
                SvcParamValue::Ipv4Hint(IpHint(v4.iter().copied().map(AData).collect())),
            ));
        }
        if !v6.is_empty() {
            params.push((
                SvcParamKey::Ipv6Hint,
                SvcParamValue::Ipv6Hint(IpHint(v6.iter().copied().map(AaaaData).collect())),
            ));
        }
        Record::from_rdata(
            owner.clone(),
            60,
            RData::HTTPS(HTTPS(SVCB::new(1, Name::root(), params))),
        )
    }

    #[test]
    fn bogus_hints_in_every_section_are_detected_and_clean_hints_are_not() {
        let bogus4 = Ipv4Addr::new(192, 0, 2, 66);
        let bogus6 = Ipv6Addr::from_str("2001:db8::66").unwrap();
        let clean4 = Ipv4Addr::new(192, 0, 2, 10);
        let clean6 = Ipv6Addr::from_str("2001:db8::10").unwrap();
        let bogus = [
            IpNet::from_str("192.0.2.66/32").unwrap(),
            IpNet::from_str("2001:db8::66/128").unwrap(),
        ];
        let owner = Name::from_str("hint.test.").unwrap();

        let mut answer = Message::new(0x1234, MessageType::Query, OpCode::Query);
        answer
            .answers
            .push(hint_record(&owner, &[clean4, bogus4], &[clean6]));
        assert!(FilteringHandler::bogus_nxdomain_target(&answer, &bogus).is_some());

        let mut authority = Message::new(0x1234, MessageType::Query, OpCode::Query);
        authority
            .authorities
            .push(hint_record(&owner, &[], &[clean6, bogus6]));
        assert!(FilteringHandler::bogus_nxdomain_target(&authority, &bogus).is_some());

        let mut additional = Message::new(0x1234, MessageType::Query, OpCode::Query);
        additional
            .additionals
            .push(hint_record(&owner, &[bogus4], &[clean6]));
        assert!(FilteringHandler::bogus_nxdomain_target(&additional, &bogus).is_some());

        let mut clean = Message::new(0x1234, MessageType::Query, OpCode::Query);
        clean
            .answers
            .push(hint_record(&owner, &[clean4], &[clean6]));
        clean.authorities.push(hint_record(&owner, &[], &[clean6]));
        clean.additionals.push(hint_record(&owner, &[clean4], &[]));
        assert!(FilteringHandler::bogus_nxdomain_target(&clean, &bogus).is_none());
    }

    #[test]
    fn bogus_ranges_match_typed_a_aaaa_and_both_hint_families_in_all_sections() {
        let ranges = [
            IpNet::from_str("198.51.100.0/24").unwrap(),
            IpNet::from_str("2001:db8:1::/48").unwrap(),
        ];
        let owner = Name::from_str("typed.test.").unwrap();
        let in4 = Ipv4Addr::new(198, 51, 100, 9);
        let in6 = Ipv6Addr::from_str("2001:db8:1::9").unwrap();
        let out4 = Ipv4Addr::new(203, 0, 113, 9);
        let out6 = Ipv6Addr::from_str("2001:db8:2::9").unwrap();

        // Each record kind and section must match independently: a matching
        // earlier record must not mask a later authority/additional/hint check.
        let matching = [
            RData::A(AData(in4)),
            RData::AAAA(AaaaData(in6)),
            svcb_data(1, ".", full_params(in4, out6)),
            svcb_data(1, ".", full_params(out4, in6)),
            https_data(1, ".", full_params(in4, out6)),
            https_data(1, ".", full_params(out4, in6)),
        ];
        for data in matching {
            for section in 0..3 {
                let mut message = Message::new(0x1234, MessageType::Query, OpCode::Query);
                let record = Record::from_rdata(owner.clone(), 60, data.clone());
                match section {
                    0 => message.answers.push(record),
                    1 => message.authorities.push(record),
                    _ => message.additionals.push(record),
                }
                assert!(
                    FilteringHandler::bogus_nxdomain_target(&message, &ranges).is_some(),
                    "record {data:?} in section {section} was not matched"
                );
            }
        }

        // Every address is outside the ranges; the no-address SVCB carries only
        // unrelated mandatory/ALPN parameters, so none of it can match.
        let mut clean = Message::new(0x1234, MessageType::Query, OpCode::Query);
        clean
            .answers
            .push(Record::from_rdata(owner.clone(), 60, RData::A(AData(out4))));
        clean.authorities.push(Record::from_rdata(
            owner.clone(),
            60,
            RData::AAAA(AaaaData(out6)),
        ));
        clean.answers.push(Record::from_rdata(
            owner.clone(),
            60,
            svcb_data(1, ".", full_params(out4, out6)),
        ));
        clean.additionals.push(Record::from_rdata(
            owner.clone(),
            60,
            https_data(
                1,
                ".",
                vec![
                    (
                        SvcParamKey::Mandatory,
                        SvcParamValue::Mandatory(Mandatory(vec![SvcParamKey::Alpn])),
                    ),
                    (
                        SvcParamKey::Alpn,
                        SvcParamValue::Alpn(Alpn(vec!["h2".to_owned()])),
                    ),
                ],
            ),
        ));
        assert!(FilteringHandler::bogus_nxdomain_target(&clean, &ranges).is_none());

        // /0 covers each family, but only once an actual address is present.
        let any = [
            IpNet::from_str("0.0.0.0/0").unwrap(),
            IpNet::from_str("::/0").unwrap(),
        ];
        assert!(FilteringHandler::bogus_nxdomain_target(&clean, &any).is_some());
    }

    #[test]
    fn bogus_ranges_keep_families_distinct_for_mapped_and_compatible_addresses() {
        let v4 = IpNet::from_str("198.51.100.0/24").unwrap();
        let mapped_range = IpNet::from_str("::ffff:198.51.100.0/120").unwrap();
        let owner = Name::from_str("family.test.").unwrap();

        let mapped = Ipv6Addr::from_str("::ffff:198.51.100.9").unwrap();
        let mut mapped_msg = Message::new(0x1234, MessageType::Query, OpCode::Query);
        mapped_msg.answers.push(Record::from_rdata(
            owner.clone(),
            60,
            RData::AAAA(AaaaData(mapped)),
        ));
        assert!(
            FilteringHandler::bogus_nxdomain_target(&mapped_msg, &[v4]).is_none(),
            "IPv4 CIDR must not match mapped AAAA data"
        );
        assert!(FilteringHandler::bogus_nxdomain_target(&mapped_msg, &[mapped_range]).is_some());

        let native4 = Ipv4Addr::new(198, 51, 100, 9);
        let mut v4_msg = Message::new(0x1234, MessageType::Query, OpCode::Query);
        v4_msg.answers.push(Record::from_rdata(
            owner.clone(),
            60,
            RData::A(AData(native4)),
        ));
        assert!(FilteringHandler::bogus_nxdomain_target(&v4_msg, &[v4]).is_some());
        assert!(
            FilteringHandler::bogus_nxdomain_target(
                &v4_msg,
                &[IpNet::from_str("::ffff:198.51.100.0/120").unwrap()]
            )
            .is_none(),
            "IPv6 CIDR must not match native IPv4 data"
        );

        let compatible = Ipv6Addr::from_str("::198.51.100.9").unwrap();
        let mut compatible_msg = Message::new(0x1234, MessageType::Query, OpCode::Query);
        compatible_msg.answers.push(Record::from_rdata(
            owner,
            60,
            RData::AAAA(AaaaData(compatible)),
        ));
        assert!(
            FilteringHandler::bogus_nxdomain_target(&compatible_msg, &[v4]).is_none(),
            "IPv4 CIDR must not match compatible IPv6 data"
        );
    }

    #[test]
    fn svcb_targets_follow_alias_and_service_mode_root_rules() {
        let qname = Name::from_str("query.test.").unwrap();
        let other = Name::from_str("other.test.").unwrap();
        let root = Name::root();

        // AliasMode with a root target advertises an unavailable service.
        let alias_root = SVCB::new(0, root.clone(), Vec::new());
        assert_eq!(
            FilteringHandler::svcb_alias_target(&alias_root, &other, &qname),
            None
        );
        let alias = SVCB::new(0, other.clone(), Vec::new());
        assert_eq!(
            FilteringHandler::svcb_alias_target(&alias, &other, &qname),
            Some(other.clone())
        );

        // ServiceMode root means the record owner: skip it only when it is the
        // already-evaluated query name, otherwise evaluate that owner.
        let service_root = SVCB::new(1, root.clone(), Vec::new());
        assert_eq!(
            FilteringHandler::svcb_alias_target(&service_root, &qname, &qname),
            None
        );
        assert_eq!(
            FilteringHandler::svcb_alias_target(&service_root, &other, &qname),
            Some(other.clone())
        );
        let service = SVCB::new(1, other.clone(), Vec::new());
        assert_eq!(
            FilteringHandler::svcb_alias_target(&service, &other, &qname),
            Some(other)
        );
    }

    fn full_params(v4: Ipv4Addr, v6: Ipv6Addr) -> Vec<(SvcParamKey, SvcParamValue)> {
        vec![
            (
                SvcParamKey::Alpn,
                SvcParamValue::Alpn(Alpn(vec!["h2".to_owned(), "http/1.1".to_owned()])),
            ),
            (SvcParamKey::Port, SvcParamValue::Port(8443)),
            (
                SvcParamKey::Ipv4Hint,
                SvcParamValue::Ipv4Hint(IpHint(vec![AData(v4)])),
            ),
            (
                SvcParamKey::EchConfigList,
                SvcParamValue::EchConfigList(EchConfigList(vec![1, 2, 3])),
            ),
            (
                SvcParamKey::Ipv6Hint,
                SvcParamValue::Ipv6Hint(IpHint(vec![AaaaData(v6)])),
            ),
            (
                SvcParamKey::Key(65280),
                SvcParamValue::Unknown(Unknown(vec![9, 8, 7])),
            ),
        ]
    }

    fn svcb_data(priority: u16, target: &str, params: Vec<(SvcParamKey, SvcParamValue)>) -> RData {
        RData::SVCB(SVCB::new(priority, Name::from_str(target).unwrap(), params))
    }

    fn https_data(priority: u16, target: &str, params: Vec<(SvcParamKey, SvcParamValue)>) -> RData {
        RData::HTTPS(HTTPS(SVCB::new(
            priority,
            Name::from_str(target).unwrap(),
            params,
        )))
    }

    fn has_ipv6_hint(data: &RData) -> bool {
        FilteringHandler::svcb(data)
            .map(|svcb| {
                svcb.svc_params
                    .iter()
                    .any(|(key, _)| *key == SvcParamKey::Ipv6Hint)
            })
            .unwrap_or(false)
    }

    #[test]
    fn strip_ipv6_records_removes_aaaa_and_hints_in_every_section() {
        let owner = Name::from_str("v6.filter.test.").unwrap();
        let v4 = Ipv4Addr::new(192, 0, 2, 10);
        let v6 = Ipv6Addr::from_str("2001:db8::10").unwrap();
        let values = full_params(v4, v6);
        let expected: Vec<_> = values
            .iter()
            .filter(|(key, _)| *key != SvcParamKey::Ipv6Hint)
            .cloned()
            .collect();

        let mut message = Message::new(0x1234, MessageType::Response, OpCode::Query);
        message.answers.push(Record::from_rdata(
            owner.clone(),
            120,
            https_data(1, ".", values.clone()),
        ));
        message.answers.push(Record::from_rdata(
            owner.clone(),
            90,
            RData::AAAA(AaaaData(v6)),
        ));
        message
            .answers
            .push(Record::from_rdata(owner.clone(), 90, RData::A(AData(v4))));
        message.authorities.push(Record::from_rdata(
            owner.clone(),
            60,
            svcb_data(0, "alias.filter.test.", values.clone()),
        ));
        message.authorities.push(Record::from_rdata(
            owner.clone(),
            60,
            RData::AAAA(AaaaData(v6)),
        ));
        message.additionals.push(Record::from_rdata(
            owner.clone(),
            30,
            https_data(2, "svc.filter.test.", values),
        ));
        message.additionals.push(Record::from_rdata(
            owner.clone(),
            30,
            RData::AAAA(AaaaData(v6)),
        ));

        FilteringHandler::strip_ipv6_records(&mut message);

        for section in [&message.answers, &message.authorities, &message.additionals] {
            assert!(
                section
                    .iter()
                    .all(|record| !matches!(&record.data, RData::AAAA(_))),
                "no AAAA may remain in any section"
            );
            assert!(
                section
                    .iter()
                    .filter(|record| FilteringHandler::svcb(&record.data).is_some())
                    .all(|record| !has_ipv6_hint(&record.data)),
                "no ipv6hint may remain in any SVCB/HTTPS record"
            );
        }

        // Answer HTTPS: owner, TTL, priority, root target and all other
        // parameters survive; AAAA is gone and A is retained.
        let answer = &message.answers[0];
        assert_eq!(answer.name, owner);
        assert_eq!(answer.ttl, 120);
        let svcb = FilteringHandler::svcb(&answer.data).unwrap();
        assert_eq!(svcb.svc_priority, 1);
        assert!(svcb.target_name.is_root());
        assert_eq!(svcb.svc_params, expected);
        assert_eq!(message.answers[1].data, RData::A(AData(v4)));

        // AliasMode/root and ServiceMode target/TTL survive stripping.
        let authority = &message.authorities[0];
        assert_eq!(authority.ttl, 60);
        let alias = FilteringHandler::svcb(&authority.data).unwrap();
        assert_eq!(alias.svc_priority, 0);
        assert_eq!(
            alias.target_name,
            Name::from_str("alias.filter.test.").unwrap()
        );
        assert_eq!(alias.svc_params, expected);

        let additional = &message.additionals[0];
        assert_eq!(additional.ttl, 30);
        let service = FilteringHandler::svcb(&additional.data).unwrap();
        assert_eq!(service.svc_priority, 2);
        assert_eq!(
            service.target_name,
            Name::from_str("svc.filter.test.").unwrap()
        );
        assert_eq!(service.svc_params, expected);
        assert_eq!(message.authorities.len(), 1);
        assert_eq!(message.additionals.len(), 1);
    }

    #[test]
    fn strip_ipv6_hint_repairs_mandatory_without_rewriting_other_params() {
        let owner = Name::from_str("mandatory.filter.test.").unwrap();
        let v4 = Ipv4Addr::new(192, 0, 2, 11);
        let v6 = Ipv6Addr::from_str("2001:db8::11").unwrap();

        // Mandatory lists ipv6hint alongside keys that stay. Only the ipv6hint
        // entries are removed; the remaining mandatory keys and every other
        // parameter keep their order and values.
        let params = vec![
            (
                SvcParamKey::Mandatory,
                SvcParamValue::Mandatory(Mandatory(vec![
                    SvcParamKey::Alpn,
                    SvcParamKey::Ipv6Hint,
                    SvcParamKey::Key(65280),
                ])),
            ),
            (
                SvcParamKey::Alpn,
                SvcParamValue::Alpn(Alpn(vec!["h2".to_owned()])),
            ),
            (
                SvcParamKey::Ipv4Hint,
                SvcParamValue::Ipv4Hint(IpHint(vec![AData(v4)])),
            ),
            (
                SvcParamKey::Ipv6Hint,
                SvcParamValue::Ipv6Hint(IpHint(vec![AaaaData(v6)])),
            ),
            (
                SvcParamKey::Key(65280),
                SvcParamValue::Unknown(Unknown(vec![9, 8, 7])),
            ),
        ];
        let mut message = Message::new(0, MessageType::Response, OpCode::Query);
        message.answers.push(Record::from_rdata(
            owner.clone(),
            60,
            https_data(1, ".", params),
        ));
        FilteringHandler::strip_ipv6_records(&mut message);
        let svcb = FilteringHandler::svcb(&message.answers[0].data).unwrap();
        let remaining = vec![SvcParamKey::Alpn, SvcParamKey::Key(65280)];
        assert_eq!(
            svcb.svc_params
                .iter()
                .find(|(key, _)| *key == SvcParamKey::Mandatory)
                .map(|(_, value)| value),
            Some(&SvcParamValue::Mandatory(Mandatory(remaining.clone())))
        );
        assert!(svcb
            .svc_params
            .iter()
            .all(|(key, _)| *key != SvcParamKey::Ipv6Hint));
        for key in &remaining {
            assert!(
                svcb.svc_params.iter().any(|(present, _)| present == key),
                "every remaining mandatory key must still be present: {key}"
            );
        }
        assert_eq!(
            svcb.svc_params
                .iter()
                .map(|(key, _)| *key)
                .collect::<Vec<_>>(),
            vec![
                SvcParamKey::Mandatory,
                SvcParamKey::Alpn,
                SvcParamKey::Ipv4Hint,
                SvcParamKey::Key(65280)
            ],
            "parameter order and unknown keys are preserved"
        );
        assert_eq!(
            svcb.svc_params.last().unwrap().1,
            SvcParamValue::Unknown(Unknown(vec![9, 8, 7]))
        );

        // Mandatory lists only ipv6hint: drop the whole mandatory param rather
        // than emit an empty (unencodable) list.
        let params = vec![
            (
                SvcParamKey::Mandatory,
                SvcParamValue::Mandatory(Mandatory(vec![SvcParamKey::Ipv6Hint])),
            ),
            (
                SvcParamKey::Ipv6Hint,
                SvcParamValue::Ipv6Hint(IpHint(vec![AaaaData(v6)])),
            ),
            (SvcParamKey::Port, SvcParamValue::Port(443)),
        ];
        let mut message = Message::new(0, MessageType::Response, OpCode::Query);
        message.answers.push(Record::from_rdata(
            owner.clone(),
            60,
            svcb_data(1, ".", params),
        ));
        FilteringHandler::strip_ipv6_records(&mut message);
        let svcb = FilteringHandler::svcb(&message.answers[0].data).unwrap();
        assert_eq!(
            svcb.svc_params,
            vec![(SvcParamKey::Port, SvcParamValue::Port(443))]
        );

        // No ipv6hint anywhere: the payload is left untouched.
        let params = vec![(SvcParamKey::Port, SvcParamValue::Port(443))];
        let mut message = Message::new(0, MessageType::Response, OpCode::Query);
        message.answers.push(Record::from_rdata(
            owner,
            60,
            svcb_data(1, ".", params.clone()),
        ));
        FilteringHandler::strip_ipv6_records(&mut message);
        let svcb = FilteringHandler::svcb(&message.answers[0].data).unwrap();
        assert_eq!(svcb.svc_params, params);
    }

    #[test]
    fn safesearch_upstream_failure_preserves_legacy_v1_decision() {
        // v1 has a single decision field: the historical SafeSearch failure
        // row was a deny. v2 keeps the truthful policy allow plus the actual
        // SERVFAIL outcome; this shim must not invent a policy change in v1.
        let queue = Arc::new(EventQueue::new(4));
        let decision = FinalDecision {
            event_id: Uuid::new_v4(),
            observed_at: Utc::now(),
            device_id: None,
            name: "allow.test".to_owned(),
            query_type: "A".to_owned(),
            protocol: "udp".to_owned(),
            allow: Some(true),
            reason_code: "safe_search_upstream_failure".to_owned(),
            policy_revision: Some(1),
            applied_rule: None,
            filter_blocked: false,
            filter_source_id: None,
            filter_source_kind: None,
            denied_alias_target: None,
            flags: FlagsDto::default(),
            client_addr: None,
            response_rcode: None,
            response_outcome: None,
            response_error: None,
        };
        let guard = EventGuard {
            queue: Some(Arc::clone(&queue)),
            decision: Some(decision),
        };
        drop(guard);
        let events = queue.drain(4);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].allow, Some(false));
        assert_eq!(events[0].reason_code, "safe_search_upstream_failure");
        assert_eq!(events[0].response_outcome, None);
        assert_eq!(events[0].response_rcode, None);
    }

    #[test]
    fn defensive_catalog_failure_uses_matching_error_code() {
        let mut decision = Some(FinalDecision::withheld(
            "malformed",
            "127.0.0.2".parse().unwrap(),
        ));
        record_failure(&mut decision, "no_response", "no_response");
        let decision = decision.expect("record_failure keeps the decision");
        assert_eq!(decision.response_outcome.as_deref(), Some("no_response"));
        assert_eq!(decision.response_error.as_deref(), Some("no_response"));
        assert_eq!(decision.response_rcode, None);
    }
}
