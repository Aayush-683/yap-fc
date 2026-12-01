//! Paths and the local API token shared by the daemon and the MCP wrapper.
use anyhow::Result;
use std::path::PathBuf;

pub fn token_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or(".".into())).join(".config"));
    base.join("yap-fc").join("token")
}

/// Any local process can reach 127.0.0.1, so every request must carry this secret.
pub fn load_or_create_token() -> Result<String> {
    let p = token_path();
    if let Ok(t) = std::fs::read_to_string(&p) {
        return Ok(t.trim().to_string());
    }
    std::fs::create_dir_all(p.parent().unwrap())?;
    let t: String = rand::random::<[u8; 16]>().iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(&p, &t)?;
    Ok(t)
}
