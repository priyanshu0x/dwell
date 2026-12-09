//! The one place HTTP clients are built, so every widget trusts the same
//! certificates.

/// An agent configuration that trusts the system's certificate store. Add
/// timeouts and the like, then `.build()`.
///
/// Windows: its own TLS stack (SChannel). ureq's default root list
/// (`RootCerts::WebPki`) reaches SChannel as the *only* trusted roots and
/// fails some major hosts' chains (Google Calendar: "unable to find any
/// user-specified roots in the final cert chain").
///
/// Elsewhere: rustls on ring, with the platform verifier, so a root the
/// administrator added to the system store is trusted here too.
pub fn agent_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    #[cfg(windows)]
    let provider = ureq::tls::TlsProvider::NativeTls;
    #[cfg(not(windows))]
    let provider = {
        // Once per process; a second call finds it installed and is ignored.
        // ring is marked deprecated for lacking post-quantum key exchange;
        // the alternative (aws-lc-rs) needs a C compiler and CMake to build.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        ureq::tls::TlsProvider::Rustls
    };
    let tls = ureq::tls::TlsConfig::builder().provider(provider).root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    ureq::Agent::config_builder().tls_config(tls)
}

/// The secure connection itself failed (certificate, protocol), whichever
/// TLS stack this build uses.
pub fn tls_failed(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Tls(_) | ureq::Error::TlsRequired => true,
        #[cfg(windows)]
        ureq::Error::NativeTls(_) => true,
        #[cfg(not(windows))]
        ureq::Error::Rustls(_) => true,
        _ => false,
    }
}

#[cfg(all(test, windows))]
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
