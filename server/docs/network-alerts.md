# Parent network alerts

The Network Alerts page uses the existing network matcher, durable source
admission, rule snapshots and retention. It does not create an agent or infer a
person. A website rule includes subdomains; its default cooldown is five minutes
per observed device (or the unknown-device bucket). In-app rules need no browser
push subscription or recipient binding.

All paths below are under `/api/network/households/{hid}` and the normal
session/CSRF middleware. Authoring requires the household administrator grant;
history permits that grant or network-events access. The application locks the
household, every sorted recipient/approver user, then the exact dashboard
session, and rechecks current session/grant authority before commit.

| Path | Methods |
| --- | --- |
| `/alert-rules` | GET, POST |
| `/alert-rules/{id}` | GET, PUT, DELETE |
| `/alert-history` | GET |
| `/alert-capabilities` | GET |
| `/alert-categories` | GET |
| `/alert-bindings` | GET, POST |
| `/alert-bindings/{id}/disable` | POST |

Writes are closed JSON. Updates/deletes require the expected rule revision.
History is bounded to 200 rows per page (UI50), using matched timestamp and UUID
cursors. Retained snapshots describe the rule when it matched; later edits do
not rewrite the explanation. Malformed/unsupported snapshots are unreadable,
not reinterpreted as a current rule. DNS and connection-only records cannot
establish an inspected page path. Source expiry removes associated history.

Browser notification controls are now connected. A rule is in-app by default;
Notify me asks permission under an explicit click and enrolls the signed-in
recipient's browser for that Home. A Home administrator's binding entry alone
is not recipient consent. Existing browsers are never enrolled automatically,
and network-only enrollment does not join the global agent broadcast.

Additional protected paths: GET `/alert-self`, POST `/alert-browser`, GET
`/alert-deliveries/{job_id}?target_id={target_id}`. Enrollment has no caller-chosen
recipient. It validates public HTTPS subscription material and uses current
session/grant authorization. The dispatcher snapshots at most64 eligible browser
targets once per job; later enrollment, reassignment or retry cannot add old
history. Each target has its own bounded lease/8 attempts. Source expiry and
revocation are rechecked before and after I/O; no DB lock spans provider I/O.

The encrypted hint contains only Home/delivery/target IDs and a <=5min expiry.
The actual service worker must fetch sensitive details with the current session
and exact recipient/material/rule/source authority, without cache or redirects.
Signed-out/wrong users and withdrawn/erased observations show no guessed message.
Pausing/removing a recipient cancels unsent jobs atomically with the successful
revision update, and permanently revokes display of old accepted hints. Re-enable
never revives those deliveries. Completed provider outcomes/history stay factual.
A stable target notification tag reduces duplicate visible notifications; uncertain
I/O remains at-least-once, not exactly-once. Accepted means push-service acceptance,
not proof of browser or OS display. Parents still need to opt in on their browser.

The form offers blocked-category rules from protected catalog labels. Matches
require actual blocked observations and known server-owned classification. A
blocklist purpose is not classification. The live classifier is still OFF/empty;
category setup is unfinished. No global setting/data import is changed by reading
labels or saving an alert. Source query/replay capacity and expired endpoint
reconnection also remain explicit followups in network-continuation.md.

The same-schema recovery build disables only new browser dispatch with
`--no-default-features`; preserve schema103 and private data. Never start an old
schema102 binary against the upgraded DB or restore a dump automatically.

Verification: the source-fenced all-target server check passed, followed by one
real HTTP/PG authoring→DNS and CONNECT ingest→typed history case. It includes
missing CSRF, stale revisions, immutable snapshots, binding cancellation,
events-only reads, foreign-household rejection and expired-session rejection.
That case is not browser-render, installed-phone or provider-send evidence.
Current receipts are in `/var/tmp/vantyr-parent-alert-api-check/` and
`/var/tmp/vantyr-parent-alert-http-runtime/`; normal UI build receipt is in
`/var/tmp/vantyr-parent-alert-ui/`. Deployment status is recorded in
`network-continuation.md`.

The notification source passed8 selected real HTTP/PG/TLS cases (including actual
ciphertext decryption, wrong-recipient reads, Home-specific consent, reassignment,
replay and source erasure) and10 checks executing the actual service worker in a
VM. Fresh owned Docker acceptance passed first-run signup/login/bootstrap and
recovery -> normal -> recovery on schema103 with the same account/session/alert
and signing identity. Live postchecks passed HTTPS/static bytes, protected routes
and unchanged DNS blocking/capture. Receipts use
`/var/tmp/vantyr-parent-browser-alert-*`. These checks do not establish native
phone/browser rendering, real provider delivery or OS notification display.
