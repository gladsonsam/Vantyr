//! Validated server configuration from environment variables.
//!
//! Every environment variable the server reads is parsed here, once, at startup —
//! except the alert-notification providers, which each read their own variables
//! in `notify::*::from_env` when the hub is built (also once, at startup).
//! Prefer `*_FILE` variants for secrets (Docker secrets); see `read_env_or_file`.

use crate::auth::oidc::OidcConfig;
use crate::http::trusted_proxy::TrustedProxies;
use crate::platform::mdns::MdnsConfig;
use axum::http::HeaderValue;
use std::net::SocketAddr;
use std::time::Duration;

/// VAPID keys for Web Push (browser push notifications). Public/private are
/// base64url (URL-safe, no padding) as produced by any VAPID keygen; `subject`
/// is the `sub` claim, a `mailto:` or `https:` contact per RFC 8292.
#[derive(Clone)]
pub struct VapidConfig {
    pub public_key: String,
    pub private_key: String,
    pub subject: String,
}

impl std::fmt::Debug for VapidConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VapidConfig")
            .field("public_key", &self.public_key)
            .field("private_key", &"[redacted]")
            .field("subject", &self.subject)
            .finish()
    }
}

/// Logging switches. Read before the tracing subscriber is installed (and so
/// before [`ServerConfig::from_env`], whose warnings need a subscriber).
#[derive(Debug, Clone, Copy)]
pub struct LogConfig {
    /// Emit logs as JSON lines (easier for Loki/ELK). When false, uses compact human-readable logs.
    pub json: bool,
    /// `NO_COLOR` is set (to any value): never emit ANSI colours.
    pub no_color: bool,
    /// `LOG_FORCE_COLOR`: emit ANSI colours even when stderr is not a terminal.
    pub force_color: bool,
}

impl LogConfig {
    pub fn from_env() -> Self {
        Self {
            json: read_env("LOG_JSON").is_some_and(|v| parse_bool(&v)),
            no_color: env_var("NO_COLOR").is_some(),
            force_color: env_var("LOG_FORCE_COLOR").is_some_and(|v| parse_strict_bool(&v)),
        }
    }
}

/// Runtime configuration validated at startup.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Server-only private storage for router credentials; never mounted in DNS.
    pub controller_key_dir: Option<std::path::PathBuf>,
    pub personal_wifi_config: Option<std::path::PathBuf>,
    /// Optional owner-only Unix transport for bundled services. Remote workers
    /// continue using verified HTTPS and the same scoped authentication.
    pub local_control_dir: Option<std::path::PathBuf>,
    pub local_dns_dir: Option<std::path::PathBuf>,
    pub local_dns_address: Option<std::net::IpAddr>,
    pub local_dns_existing: Option<crate::network::local_appliance::ExistingDns>,
    #[cfg(target_os = "linux")]
    pub home_proxy: Option<crate::network::home_proxy_runtime::Options>,
    pub database_url: String,
    /// Parsed listen address (validated).
    pub listen: SocketAddr,
    pub static_dir: String,
    pub pool_max_connections: u32,
    /// Background retention job interval (seconds).
    pub retention_interval_secs: u64,
    /// Delete `alert_rule_events` (and screenshot blobs via FK) older than this many days. `None` = skip.
    pub alert_event_retention_days: Option<i64>,
    /// Delete `agent_software` rows with `captured_at` older than this many days. `None` = skip.
    pub software_inventory_retention_days: Option<i64>,
    /// Delete `scheduled_script_executions` rows with `created_at` older than this many days.
    /// Defaults to 90 so this append-only table can't grow unbounded; `0` disables (`None`).
    pub script_execution_retention_days: Option<i64>,
    /// Delete `agent_metrics` (resource health history) rows older than this many days.
    /// Defaults to 90; `0` disables (`None`). The table is append-only and time-series.
    pub metrics_retention_days: Option<i64>,
    /// Filesystem directory for the screen-history ("Recall") JPEG blob store.
    /// Frame index rows live in Postgres; the bytes live here. Defaults to
    /// `./screen_history`. Created on startup if missing.
    pub screen_history_dir: std::path::PathBuf,
    /// Drop `screen_frames` day-partitions (and their blob dirs) older than this
    /// many days. Defaults to 30; `0` disables (`None`). This is the highest-volume
    /// table, so a bound is kept on by default.
    pub screen_history_retention_days: Option<i64>,
    /// Expose Prometheus metrics at `/metrics`.
    pub metrics_enabled: bool,
    /// 0 = disabled. Otherwise max requests per second per client IP (dashboard + API).
    pub api_rate_limit_per_second: u64,
    /// Reverse proxies whose `X-Forwarded-For`/`X-Real-IP`/`X-Forwarded-Proto` we trust for
    /// security decisions. Empty (default) trusts nobody and keys on the direct TCP peer.
    pub trusted_proxies: TrustedProxies,
    /// Explicit operator keys, or populated from private persistent storage
    /// during main startup before the notifier and public-key endpoint exist.
    pub vapid: Option<VapidConfig>,
    pub(crate) automatic_vapid: Option<crate::notify::keys::Options>,
    /// `ALLOW_INSECURE_DASHBOARD_OPEN` as requested. Only honoured in debug builds
    /// (see `bootstrap_dashboard_users` in `main.rs`).
    pub allow_insecure_dashboard_open: bool,
    /// Username for the default admin bootstrapped when no dashboard users exist.
    pub admin_username: String,
    /// Optional `ADMIN_PASSWORD` for unattended first-user bootstrap. When unset,
    /// a fresh installation requires the browser first-run account setup.
    pub admin_password: Option<String>,
    /// Per-agent Wake-on-LAN throttle. Zero disables it.
    pub wol_min_interval: Duration,
    /// Allow dashboard-initiated scripts and interactive terminals.
    pub allow_remote_script: bool,
    /// Timezone the scheduler matches `fire_minute` / `day_of_week` in. UTC when
    /// `SCHEDULER_TIMEZONE` is unset or invalid.
    pub scheduler_tz: chrono_tz::Tz,
    /// Bearer token for `GET /api/integration/agents/live`; `None` disables it.
    pub integration_api_token: Option<String>,
    /// Public base URL (no trailing slash) for deep links in external notifications.
    pub public_base_url: Option<String>,
    /// Reject requests whose `X-Forwarded-Proto` is not HTTPS (except health/metrics).
    pub enforce_https: bool,
    /// Origins allowed to make credentialed cross-origin requests. Empty (default)
    /// emits no CORS headers.
    pub cors_origins: Vec<HeaderValue>,
    /// Always mark session/OIDC cookies `Secure` (otherwise only when the request
    /// arrived over HTTPS per `X-Forwarded-Proto`).
    pub cookie_secure: bool,
    /// Dashboard SSO; `None` unless issuer, client id/secret, and redirect URL are all set.
    pub oidc: Option<OidcConfig>,
    /// LAN discovery (`_vantyr._tcp`) advertisement.
    pub mdns: MdnsConfig,
    /// Return the underlying error text in 500 bodies instead of a generic message.
    pub expose_internal_errors: bool,
}

fn read_env(name: &str) -> Option<String> {
    read_env_or_file(name).filter(|s| !s.trim().is_empty())
}

/// Resolve the Recall root identically for the server and offline maintenance CLI.
pub fn screen_history_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(
        read_env("SCREEN_HISTORY_DIR").unwrap_or_else(|| "./screen_history".to_string()),
    )
}

/// Value of `NAME` from the process environment only (no `_FILE` fallback).
fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Value from `NAME` or raw contents of `NAME_FILE` (Docker secrets).
fn read_env_or_file(name: &str) -> Option<String> {
    if let Ok(val) = std::env::var(name) {
        return Some(val);
    }
    let file_key = format!("{name}_FILE");
    let path = std::env::var(file_key).ok()?;
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
}

fn parse_bool(s: &str) -> bool {
    matches!(
        s.trim(),
        "1" | "true" | "TRUE" | "yes" | "YES" | "on" | "ON"
    )
}

/// The narrower truthy set some older flags accept: exact match, no trimming, no `on`.
fn parse_strict_bool(s: &str) -> bool {
    matches!(s, "1" | "true" | "TRUE" | "yes" | "YES")
}

/// `CORS_ORIGINS`: comma-separated origins. Unparseable entries are dropped.
fn parse_cors_origins(raw: &str) -> Vec<HeaderValue> {
    let raw = raw.trim();
    if raw.is_empty() {
        // Default: do not emit CORS headers. Browser cross-origin requests will be blocked.
        // Production deployments should set CORS_ORIGINS explicitly.
        return Vec::new();
    }

    let origins: Vec<HeaderValue> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<HeaderValue>().ok())
        .collect();

    if origins.is_empty() {
        tracing::warn!("CORS_ORIGINS was set but no valid origins were parsed; CORS is disabled.");
    }
    origins
}

impl ServerConfig {
    /// Load and validate configuration. Fails fast on invalid values. Call after the
    /// tracing subscriber is installed: some parse problems are logged as warnings.
    pub fn from_env() -> anyhow::Result<Self> {
        let database_url = read_env_or_file("DATABASE_URL")
            .unwrap_or_else(|| "postgres://monitor:monitor@localhost:5432/monitor".to_string());
        if !database_url.starts_with("postgres://") && !database_url.starts_with("postgresql://") {
            anyhow::bail!("DATABASE_URL must be a postgres:// or postgresql:// connection string");
        }

        let listen_s =
            read_env_or_file("LISTEN_ADDR").unwrap_or_else(|| "0.0.0.0:9000".to_string());
        let listen: SocketAddr = listen_s
            .parse()
            .map_err(|e| anyhow::anyhow!("LISTEN_ADDR invalid ({listen_s}): {e}"))?;

        let static_dir = read_env_or_file("STATIC_DIR").unwrap_or_else(|| "./static".to_string());

        let pool_max_connections: u32 = read_env("POOL_MAX_CONNECTIONS")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(20);
        if !(1..=200).contains(&pool_max_connections) {
            anyhow::bail!("POOL_MAX_CONNECTIONS must be between 1 and 200");
        }

        let retention_interval_secs: u64 = read_env("RETENTION_INTERVAL_SECS")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(3600);
        if retention_interval_secs < 60 {
            anyhow::bail!("RETENTION_INTERVAL_SECS must be at least 60");
        }

        let alert_event_retention_days: Option<i64> = read_env("ALERT_EVENT_RETENTION_DAYS")
            .map(|s| s.parse())
            .transpose()?;
        if let Some(d) = alert_event_retention_days {
            if d < 1 {
                anyhow::bail!("ALERT_EVENT_RETENTION_DAYS must be >= 1 when set");
            }
        }

        let software_inventory_retention_days: Option<i64> =
            read_env("SOFTWARE_INVENTORY_RETENTION_DAYS")
                .map(|s| s.parse())
                .transpose()?;
        if let Some(d) = software_inventory_retention_days {
            if d < 1 {
                anyhow::bail!("SOFTWARE_INVENTORY_RETENTION_DAYS must be >= 1 when set");
            }
        }

        // Unlike the two above, this defaults ON (90 days) because the table is
        // append-only with no other bound; `0` opts out of pruning entirely.
        let script_execution_retention_days: Option<i64> =
            match read_env("SCRIPT_EXECUTION_RETENTION_DAYS") {
                Some(s) => {
                    let d: i64 = s.parse()?;
                    if d < 0 {
                        anyhow::bail!(
                            "SCRIPT_EXECUTION_RETENTION_DAYS must be >= 0 (0 disables pruning)"
                        );
                    }
                    if d == 0 {
                        None
                    } else {
                        Some(d)
                    }
                }
                None => Some(90),
            };

        // Same convention as scheduled-script retention: default ON (90 days),
        // `0` opts out. Resource samples are time-series and append-only.
        let metrics_retention_days: Option<i64> = match read_env("METRICS_RETENTION_DAYS") {
            Some(s) => {
                let d: i64 = s.parse()?;
                if d < 0 {
                    anyhow::bail!("METRICS_RETENTION_DAYS must be >= 0 (0 disables pruning)");
                }
                if d == 0 {
                    None
                } else {
                    Some(d)
                }
            }
            None => Some(90),
        };

        let screen_history_dir = screen_history_dir();

        // Same convention as metrics/script retention: default ON, `0` opts out.
        // Kept lower (30d) than the 90d telemetry default because frames dominate storage.
        let screen_history_retention_days: Option<i64> =
            match read_env("SCREEN_HISTORY_RETENTION_DAYS") {
                Some(s) => {
                    let d: i64 = s.parse()?;
                    if d < 0 {
                        anyhow::bail!(
                            "SCREEN_HISTORY_RETENTION_DAYS must be >= 0 (0 disables pruning)"
                        );
                    }
                    if d == 0 {
                        None
                    } else {
                        Some(d)
                    }
                }
                None => Some(30),
            };

        let metrics_enabled = read_env("METRICS_ENABLED").is_none_or(|v| parse_bool(&v));

        let api_rate_limit_per_second: u64 = read_env("API_RATE_LIMIT_PER_SECOND")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(0);

        // Explicit keys remain authoritative. Otherwise main initializes a
        // stable private child of the configured persistent application store.
        let vapid_subject = read_env("VAPID_SUBJECT")
            .map(|value| value.trim().to_owned())
            .or_else(|| {
                read_env("PUBLIC_BASE_URL")
                    .map(|value| value.trim().to_owned())
                    .filter(|url| url.starts_with("https://"))
            })
            .unwrap_or_else(|| "mailto:admin@localhost".to_string());
        let (vapid, automatic_vapid) =
            match (read_env("VAPID_PUBLIC_KEY"), read_env("VAPID_PRIVATE_KEY")) {
                (Some(public_key), Some(private_key)) => {
                    let config = VapidConfig {
                        public_key: public_key.trim().into(),
                        private_key: private_key.trim().into(),
                        subject: vapid_subject,
                    };
                    crate::notify::keys::validate(&config)?;
                    (Some(config), None)
                }
                (None, None) => {
                    let options = read_env("VANTYR_NOTIFICATION_KEY_DIR").map(|directory| {
                        crate::notify::keys::Options {
                            directory: directory.into(),
                            subject: vapid_subject,
                        }
                    });
                    (None, if cfg!(unix) { options } else { None })
                }
                _ => {
                    anyhow::bail!(
                        "VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY must be configured together"
                    )
                }
            };

        let trusted_proxies = match read_env("TRUSTED_PROXY_CIDRS") {
            Some(s) => {
                let (tp, invalid) = TrustedProxies::parse_list(&s);
                if !invalid.is_empty() {
                    anyhow::bail!(
                        "TRUSTED_PROXY_CIDRS has invalid CIDR/IP entries: {}",
                        invalid.join(", ")
                    );
                }
                tp
            }
            None => TrustedProxies::default(),
        };

        let allow_insecure_dashboard_open =
            read_env_or_file("ALLOW_INSECURE_DASHBOARD_OPEN").is_some_and(|v| parse_bool(&v));

        let admin_username = read_env_or_file("ADMIN_USERNAME")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "admin".to_string());

        let admin_password = read_env_or_file("ADMIN_PASSWORD").filter(|s| !s.is_empty());

        let wol_min_interval = Duration::from_secs(
            env_var("WOL_MIN_INTERVAL_SECS")
                .and_then(|s| s.parse().ok())
                .unwrap_or(15),
        );

        let allow_remote_script =
            read_env_or_file("ALLOW_REMOTE_SCRIPT_EXECUTION").is_some_and(|v| parse_bool(&v));

        let scheduler_tz: chrono_tz::Tz = read_env_or_file("SCHEDULER_TIMEZONE")
            .and_then(|s| s.trim().parse::<chrono_tz::Tz>().ok())
            .unwrap_or(chrono_tz::UTC);

        let integration_api_token = read_env_or_file("INTEGRATION_API_TOKEN")
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string());

        let public_base_url = read_env_or_file("PUBLIC_BASE_URL")
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty());

        let enforce_https = env_var("ENFORCE_HTTPS").is_none_or(|v| parse_bool(&v));

        let cors_origins = parse_cors_origins(&env_var("CORS_ORIGINS").unwrap_or_default());

        let cookie_secure = env_var("COOKIE_SECURE").is_some_and(|v| parse_strict_bool(&v));

        let oidc = oidc_from_env();

        let mdns = mdns_from_env(listen.port(), public_base_url.as_deref());

        let expose_internal_errors =
            env_var("EXPOSE_INTERNAL_ERRORS").is_some_and(|v| parse_strict_bool(&v));

        let local_control_dir = read_env("VANTYR_LOCAL_CONTROL_DIR").map(std::path::PathBuf::from);
        let controller_key_dir =
            read_env("VANTYR_CONTROLLER_KEY_DIR").map(std::path::PathBuf::from);
        let personal_wifi_config =
            read_env("VANTYR_PERSONAL_WIFI_CONFIG").map(std::path::PathBuf::from);
        let local_dns_dir = read_env("VANTYR_LOCAL_DNS_DIR").map(std::path::PathBuf::from);
        let local_dns_address = read_env("VANTYR_LOCAL_DNS_ADDRESS")
            .map(|value| value.parse::<std::net::IpAddr>())
            .transpose()?;
        let local_dns_existing = match (
            read_env("VANTYR_LOCAL_DNS_ADOPT_GATEWAY"),
            read_env("VANTYR_LOCAL_DNS_ADOPT_CREDENTIAL"),
            read_env("VANTYR_LOCAL_DNS_ADOPT_CONFIG"),
        ) {
            (None, None, None) => None,
            (Some(gateway), Some(credential), Some(config_file)) => {
                Some(crate::network::local_appliance::ExistingDns {
                    gateway_id: gateway.parse()?,
                    credential_id: credential.parse()?,
                    config_file: config_file.into(),
                })
            }
            _ => anyhow::bail!(
                "Existing DNS adoption requires its gateway, credential and config file together"
            ),
        };
        anyhow::ensure!(
            local_dns_existing.is_none() || local_dns_dir.is_some(),
            "Existing DNS adoption requires the bundled DNS state directory"
        );
        anyhow::ensure!(
            local_dns_dir.is_none()
                || local_dns_address
                    .is_some_and(|address| !address.is_unspecified() && !address.is_loopback()),
            "Bundled DNS needs its concrete LAN address"
        );
        anyhow::ensure!(
            local_dns_dir.is_none() || local_control_dir.is_some(),
            "Bundled DNS needs a private local control directory"
        );
        anyhow::ensure!(
            cfg!(unix) || local_control_dir.is_none(),
            "Private appliance transport requires Unix"
        );
        let home_proxy_directory = read_env("VANTYR_HOME_PROXY_DIR");
        anyhow::ensure!(
            cfg!(target_os = "linux") || home_proxy_directory.is_none(),
            "Bundled home web protection currently requires Linux"
        );
        #[cfg(target_os = "linux")]
        let home_proxy = match home_proxy_directory {
            None => None,
            Some(directory) => {
                let dns_directory = local_dns_dir
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("Home web protection requires bundled DNS"))?;
                let address = local_dns_address.ok_or_else(|| {
                    anyhow::anyhow!("Home web protection requires the configured LAN address")
                })?;
                let port = read_env("VANTYR_HOME_PROXY_PORT")
                    .map(|value| value.parse::<u16>())
                    .transpose()?
                    .unwrap_or(15354);
                let options = crate::network::home_proxy_runtime::Options {
                    directory: directory.into(),
                    endpoint: SocketAddr::new(address, port),
                    bind_address: read_env("VANTYR_HOME_PROXY_BIND_ADDRESS")
                        .map(|value| value.parse::<std::net::IpAddr>())
                        .transpose()?
                        .unwrap_or(address),
                    dns_server: read_env("VANTYR_HOME_PROXY_DNS_SERVER")
                        .map(|value| value.parse::<SocketAddr>())
                        .transpose()?
                        .unwrap_or(SocketAddr::new(address, 53)),
                    dns_worker: read_env("VANTYR_LOCAL_DNS_WORKER")
                        .unwrap_or_else(|| "home-dns".into()),
                };
                options.validate(dns_directory)?;
                Some(options)
            }
        };
        Ok(Self {
            controller_key_dir,
            personal_wifi_config,
            local_control_dir,
            local_dns_dir,
            local_dns_address,
            local_dns_existing,
            #[cfg(target_os = "linux")]
            home_proxy,
            database_url,
            listen,
            static_dir,
            pool_max_connections,
            retention_interval_secs,
            alert_event_retention_days,
            software_inventory_retention_days,
            script_execution_retention_days,
            metrics_retention_days,
            screen_history_dir,
            screen_history_retention_days,
            metrics_enabled,
            api_rate_limit_per_second,
            trusted_proxies,
            vapid,
            automatic_vapid,
            allow_insecure_dashboard_open,
            admin_username,
            admin_password,
            wol_min_interval,
            allow_remote_script,
            scheduler_tz,
            integration_api_token,
            public_base_url,
            enforce_https,
            cors_origins,
            cookie_secure,
            oidc,
            mdns,
            expose_internal_errors,
        })
    }
}

/// LAN discovery. Variables are read from the environment only (no `_FILE` fallback).
fn mdns_from_env(listen_port: u16, public_base_url: Option<&str>) -> MdnsConfig {
    let falsy = |v: String| {
        matches!(
            v.trim(),
            "0" | "false" | "FALSE" | "no" | "NO" | "off" | "OFF"
        )
    };
    let disabled = env_var("VANTYR_MDNS_DISABLE").is_some_and(|v| parse_bool(&v))
        || env_var("VANTYR_MDNS").is_some_and(falsy);

    // An explicit `wss://` URL wins; otherwise derive one from the public base URL.
    let wss_url = env_var("VANTYR_MDNS_WSS_URL")
        .map(|u| u.trim().to_string())
        .filter(|t| !t.is_empty() && t.starts_with("wss://"))
        .or_else(|| {
            let base = public_base_url?;
            let rest = base
                .strip_prefix("https://")
                .or_else(|| base.strip_prefix("http://"))?;
            Some(format!("wss://{rest}/ws/agent"))
        });

    let port = env_var("VANTYR_MDNS_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(listen_port);

    let addresses = env_var("VANTYR_MDNS_ADDRESSES")
        .map(|s| s.trim().to_string())
        .filter(|t| !t.is_empty());

    let computer_name = env_var("COMPUTERNAME")
        .or_else(|| env_var("HOSTNAME"))
        .unwrap_or_else(|| "vantyr".into());

    MdnsConfig {
        disabled,
        wss_url,
        port,
        addresses,
        computer_name,
    }
}

/// OIDC login (Authentik, etc.). Variables are read from the environment only
/// (no `_FILE` fallback).
fn oidc_from_env() -> Option<OidcConfig> {
    let issuer_url = env_var("OIDC_ISSUER_URL")?.trim().to_string();
    let client_id = env_var("OIDC_CLIENT_ID")?.trim().to_string();
    let client_secret = env_var("OIDC_CLIENT_SECRET")?.trim().to_string();
    let redirect_url = env_var("OIDC_REDIRECT_URL")?.trim().to_string();
    if issuer_url.is_empty()
        || client_id.is_empty()
        || client_secret.is_empty()
        || redirect_url.is_empty()
    {
        return None;
    }
    let scopes_raw = env_var("OIDC_SCOPES").unwrap_or_else(|| "openid profile email".to_string());
    let scopes = scopes_raw
        .split_whitespace()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    Some(OidcConfig {
        issuer_url,
        client_id,
        client_secret,
        redirect_url,
        scopes,
        admin_group: env_var("OIDC_ADMIN_GROUP").filter(|s| !s.trim().is_empty()),
        operator_group: env_var("OIDC_OPERATOR_GROUP").filter(|s| !s.trim().is_empty()),
        allowed_groups: env_var("OIDC_ALLOWED_GROUPS")
            .map(|raw| {
                raw.split([',', ' '])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
        auto_login: env_var("OIDC_AUTO_LOGIN").is_some_and(|v| {
            matches!(
                v.trim(),
                "1" | "true" | "TRUE" | "True" | "yes" | "YES" | "on" | "ON"
            )
        }),
    })
}
