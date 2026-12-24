//! Central policy validation must accept only paths the worker preserves.
use vantyr_network_policy::http_policy::{
    validate_canonical_http_host, validate_canonical_http_path,
};
use vantyr_network_proxy::config::{map_rule_host, map_rule_path};

#[test]
fn accepted_central_rule_bytes_survive_the_worker_uri_adapter_unchanged() {
    for path in [
        "/",
        "/feed",
        "/feed/",
        "/oauth/token",
        "/password/reset",
        "/a//b",
        "/name%20with%20space",
        "/x%3Ay",
        "/caf%C3%A9",
        "/x!$&'()*+,;=:@",
    ] {
        validate_canonical_http_path(path).unwrap();
        assert_eq!(map_rule_path(path).unwrap(), path);
    }
    for host in ["example.test", "a-b.example.test", "127.0.0.1"] {
        validate_canonical_http_host(host).unwrap();
        assert_eq!(map_rule_host(host).unwrap(), host);
    }
}
