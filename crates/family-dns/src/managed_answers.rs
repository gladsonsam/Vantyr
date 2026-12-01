use crate::config::Config;
use vantyr_network_dns_settings::AnswerSettings;
pub fn capture(config: &Config) -> AnswerSettings {
    AnswerSettings {
        edns_client_subnet: config.cache.edns_client_subnet.clone(),
        disable_ipv6: config.cache.disable_ipv6,
        use_hosts_file: config.cache.use_hosts_file,
        bogus_nxdomain_ips: config.cache.bogus_nxdomain_ips.clone(),
    }
}
pub fn apply(config: &mut Config, settings: &AnswerSettings) -> anyhow::Result<()> {
    settings.validate()?;
    config.cache.edns_client_subnet = settings.edns_client_subnet.clone();
    config.cache.disable_ipv6 = settings.disable_ipv6;
    config.cache.use_hosts_file = settings.use_hosts_file;
    config.cache.bogus_nxdomain_ips = settings.bogus_nxdomain_ips.clone();
    config.validate()?;
    Ok(())
}
