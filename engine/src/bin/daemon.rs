//! yap-fc daemon (headless): env-configured wrapper around `yapfc_engine::server`.
use anyhow::Result;
use yapfc_engine::call::{load_speech, SipConfig};
use yapfc_engine::config::load_or_create_token;
use yapfc_engine::server::{serve, App};

#[tokio::main]
async fn main() -> Result<()> {
    yapfc_engine::perf::no_throttle();
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or("info,hickory_net=warn,hickory_resolver=warn".into()))
        .init();
    let cfg = SipConfig {
        user: std::env::var("YAPFC_SIP_USER")?,
        pass: std::env::var("YAPFC_SIP_PASS")?,
        domain: std::env::var("YAPFC_SIP_DOMAIN").unwrap_or("sip.linphone.org".into()),
        callee: std::env::var("YAPFC_CALLEE").ok(),
        display_name: std::env::var("YAPFC_DISPLAY_NAME").unwrap_or("Claude".into()),
        wide: std::env::var("YAPFC_WIDE").as_deref() != Ok("0"),
    };
    let speech = load_speech(&std::env::var("YAPFC_MODELS").unwrap_or("../models".into()))?;
    let app = App::new(cfg, speech, load_or_create_token()?);
    serve(app, &std::env::var("YAPFC_PORT").unwrap_or("7788".into())).await
}
