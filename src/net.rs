//! The one place HTTP clients are built, so every widget trusts the same
//! certificates.

/// An agent configuration on Windows' TLS stack (SChannel) that trusts the
/// Windows certificate store. Add timeouts and the like, then `.build()`.
///
/// ureq's default root list (`RootCerts::WebPki`) reaches SChannel as the
/// *only* trusted roots and fails some major hosts' chains (Google Calendar:
/// "unable to find any user-specified roots in the final cert chain").
pub fn agent_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder().tls_config(tls)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    /// Live, read-only GET of DWELL_TEST_URL through `agent_config` and,
    /// for comparison, ureq's default roots. With DWELL_TEST_TODOIST=1 it
    /// sends the Kotlin app's stored Todoist token. Prints only the outcome's
    /// kind: `cargo test live_tls -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_tls() {
        let url = std::env::var("DWELL_TEST_URL").expect("DWELL_TEST_URL");
        let token = std::env::var("DWELL_TEST_TODOIST").is_ok().then(|| {
            use crate::secrets::SecretStore;
            crate::secrets::CredentialStore::kotlin().get("widget.com.droidslife.screensaver.todos.apiToken").unwrap().expect("no Kotlin Todoist token")
        });
        let default_roots = ureq::Agent::config_builder()
            .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build());
        for (name, config) in [("platform verifier", super::agent_config()), ("ureq default roots", default_roots)] {
            let agent: ureq::Agent = config.timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build().into();
            let mut request = agent.get(&url);
            if let Some(token) = &token {
                request = request.header("Authorization", &format!("Bearer {token}"));
            }
            let outcome = match request.call() {
                Ok(response) => format!("HTTP {}", response.status().as_u16()),
                Err(ureq::Error::NativeTls(tls)) => format!("TLS error: {tls}"),
                // Other variants can quote the URL.
                Err(error) => format!("error {}", format!("{error:?}").split(['(', ' ', '{']).next().unwrap_or_default()),
            };
            println!("live tls, {name}: {outcome}");
        }
    }
}
