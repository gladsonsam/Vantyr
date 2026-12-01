# Fixed block page listener (candidate, source only)

This slice adds one optional, default-off `sinkhole_page_listener` block to the
worker's operator config. It runs a small, independent HTTP/1 listener that
returns one constant, neutral HTML document with status 403. It is not a
management API and adds no frontend or server route.

## Separate from DNS answers

The page is **transport only**. It neither reads a snapshot nor changes deny
mode. It does not look at `Host`, path, query, `Referer`, `Cookie` or
`Authorization`, does no device/reason lookup, and never interpolates request
data into the response. Enabling it does not switch a query to NXDOMAIN,
REFUSED or sinkhole, and does not repoint any configured sinkhole IP.

A browser sees the page only when an operator has separately configured
sinkhole answers that point to an address this listener actually serves, **and**
the browser then issues a plain HTTP request to port 80. The default bind
address is loopback on a high port; binding `0.0.0.0` is an explicit,
audited operator choice and is not itself a page IP. A high-port fetch in a
test is direct page access, not browser interception. HTTPS/HSTS failures are
unchanged: there is no TLS listener, no MITM and no certificate bypass here.

## Config shape

```json
"sinkhole_page_listener": {
  "enabled": false,
  "bind": { "address": "127.0.0.1", "port": 15353, "allow_non_loopback": false },
  "allow_privileged_port": false
}
```

Omitted means old bundle bytes are unchanged. `enabled: true` is the only
enablement. `bind` uses the same validated shape as other listeners. Port zero
is allowed for loopback tests. A privileged port is rejected unless
`allow_privileged_port` is true, and even then only exactly port 80 is accepted.
Non-loopback binds require `bind.allow_non_loopback`; unspecified, multicast,
broadcast and public addresses are rejected. No network setup is automatic.
The whole block is transport identity: a reload that changes any field is
rejected, and a controller pull preserves it.

## Request bounds

- GET and HEAD return the constant page (403). HEAD omits the entity but keeps
  the same Content-Length. Other methods get 405.
- Body-framed requests (any `Transfer-Encoding`, or a non-zero `Content-Length`)
  are rejected before the body is drained.
- At most 32 headers and about 8 KiB of request head, a 2 KiB URI bound, a
  2-second header-read timeout and a 5-second per-connection deadline.
- One request per connection, no keep-alive, at most 32 concurrent connections
  with one bounded task each. Global concurrency and one-request connections
  are the only admission control in this slice; there is no per-source rate
  map, no framework middleware and no request tracing.
- Fixed headers only: `Content-Security-Policy: sandbox; default-src 'none';
  style-src 'unsafe-inline'; base-uri 'none'; form-action 'none';
  frame-ancestors 'none'`, `Referrer-Policy: no-referrer`,
  `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`. No
  `Set-Cookie`, CORS or authentication header is emitted. Nothing is logged or
  attributed from a request.

Startup binds once before publishing the task, passes the actual bound address
through the existing duplicate/upstream-loop guards, and rolls back every
socket if any guard fails. Stop, stop_shared and stop_and_wait cancel, abort
and join the page task and its connection tasks; the DoQ release contract is
unchanged.
