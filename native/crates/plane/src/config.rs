//! Relay's settings the plugin reads (pluginconfig.go's JSON), read fresh
//! for each use so a change in Settings applies at once.

use serde::Deserialize;

use crate::host::Host;

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PlaneConfig {
    pub base_url: String,
    /// The web UI ("Open in Plane"); derived from base_url when empty.
    pub app_url: String,
    pub client_id: String,
    /// The workspace slug; normally found from the app installation.
    pub workspace: String,
    pub redirect_port: u16,
    pub scope: String,
}

impl PlaneConfig {
    pub fn base(&self) -> String {
        self.base_url.trim_end_matches('/').to_string()
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/oauth/callback", self.redirect_port)
    }

    /// The Plane web UI base, for "Open in Plane".
    pub fn app_url(&self) -> String {
        if !self.app_url.is_empty() {
            return self.app_url.trim_end_matches('/').to_string();
        }
        match url::Url::parse(&self.base_url) {
            Ok(u) if u.host_str().is_some_and(|h| !h.is_empty()) => {
                let host = u.host_str().unwrap_or("");
                if host == "api.plane.so" {
                    return "https://app.plane.so".into();
                }
                match u.port() {
                    Some(p) => format!("{}://{host}:{p}", u.scheme()),
                    None => format!("{}://{host}", u.scheme()),
                }
            }
            _ => "https://app.plane.so".into(),
        }
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentConfig {
    pub name: String,
    pub label: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct SyncConfig {
    pub interval_seconds: u64,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ProjectsConfig {
    pub order: Vec<String>,
    pub colors: std::collections::BTreeMap<String, String>,
    pub capture: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PlanningConfig {
    pub buffer: bool,
    pub buffer_org: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ShipLogConfig {
    pub repo: String,
}

fn read<T: for<'de> Deserialize<'de> + Default>(host: &dyn Host, section: &str) -> T {
    serde_json::from_value(host.config(section)).unwrap_or_default()
}

pub fn plane(host: &dyn Host) -> PlaneConfig {
    read(host, "plane")
}

pub fn agent(host: &dyn Host) -> AgentConfig {
    read(host, "agent")
}

pub fn sync(host: &dyn Host) -> SyncConfig {
    read(host, "sync")
}

pub fn projects(host: &dyn Host) -> ProjectsConfig {
    read(host, "projects")
}

pub fn planning(host: &dyn Host) -> PlanningConfig {
    read(host, "planning")
}

pub fn shiplog(host: &dyn Host) -> ShipLogConfig {
    read(host, "shiplog")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_url_from_base() {
        let c = |base: &str, app: &str| PlaneConfig { base_url: base.into(), app_url: app.into(), ..Default::default() };
        assert_eq!(c("https://api.plane.so", "").app_url(), "https://app.plane.so");
        assert_eq!(c("https://plane.example.com/", "").app_url(), "https://plane.example.com");
        assert_eq!(c("http://localhost:8000", "").app_url(), "http://localhost:8000");
        assert_eq!(c("", "").app_url(), "https://app.plane.so");
        assert_eq!(c("https://api.plane.so", "https://my.plane/").app_url(), "https://my.plane");
        assert_eq!(c("https://x.dev/", "").base(), "https://x.dev");
        let p = PlaneConfig { redirect_port: 8765, ..Default::default() };
        assert_eq!(p.redirect_uri(), "http://127.0.0.1:8765/oauth/callback");
    }
}
