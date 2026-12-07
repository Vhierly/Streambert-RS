pub mod resolver;
pub mod wire;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{CoreError, Result};
use crate::storage::Storage;
use crate::url_guard::{validate_http_url, UrlPolicy};

const DOH_SETTINGS_KEY: &str = "doh_settings";
const MAX_CUSTOM_URL_LEN: usize = 512;

/// Built-in and custom DNS-over-HTTPS resolver providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DohProvider {
    Cloudflare,
    Google,
    Quad9,
    AdGuard,
    Custom,
}

impl DohProvider {
    /// Returns the preset RFC 8484 endpoint URL for built-in providers.
    pub fn preset_url(&self) -> Option<&'static str> {
        match self {
            Self::Cloudflare => Some("https://1.1.1.1/dns-query"),
            Self::Google => Some("https://8.8.8.8/dns-query"),
            Self::Quad9 => Some("https://9.9.9.9:5053/dns-query"),
            Self::AdGuard => Some("https://94.140.14.14/dns-query"),
            Self::Custom => None,
        }
    }
}

/// Persisted DNS-over-HTTPS configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DohSettings {
    pub enabled: bool,
    pub provider: DohProvider,
    pub custom_url: String,
}

impl Default for DohSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: DohProvider::Cloudflare,
            custom_url: String::new(),
        }
    }
}

impl DohSettings {
    /// Validates `custom_url` bounds and checks the resolved DoH endpoint URL.
    pub fn validate(&self) -> Result<Option<Url>> {
        let trimmed_custom = self.custom_url.trim();
        if trimmed_custom.len() > MAX_CUSTOM_URL_LEN {
            return Err(CoreError::InvalidConfig(format!(
                "custom DoH URL exceeds {MAX_CUSTOM_URL_LEN} characters"
            )));
        }
        self.resolve_endpoint()
    }

    /// Resolves and validates the active DoH endpoint URL, or returns `Ok(None)` when disabled.
    pub fn resolve_endpoint(&self) -> Result<Option<Url>> {
        if !self.enabled {
            return Ok(None);
        }

        let parsed = match self.provider {
            DohProvider::Custom => {
                let url_str = validate_custom_url(&self.custom_url)?;
                validate_http_url(url_str, true, UrlPolicy::PublicOnly)?
            }
            preset => {
                let url_str = preset.preset_url().ok_or_else(|| {
                    CoreError::InvalidConfig("missing preset URL for DoH provider".to_owned())
                })?;
                validate_http_url(url_str, true, UrlPolicy::PublicOnly)?
            }
        };

        Ok(Some(parsed))
    }

    /// Loads `doh_settings` from `storage`, returning [`DohSettings::default`] if absent.
    pub fn load(storage: &Storage) -> Result<Self> {
        Ok(storage.get_setting(DOH_SETTINGS_KEY)?.unwrap_or_default())
    }

    /// Validates, trims `custom_url`, and persists `doh_settings` to `storage`.
    pub fn save(&self, storage: &Storage) -> Result<()> {
        self.validate()?;
        let trimmed_custom = self.custom_url.trim();

        let normalized = Self {
            enabled: self.enabled,
            provider: self.provider,
            custom_url: trimmed_custom.to_owned(),
        };
        storage.set_setting(DOH_SETTINGS_KEY, &normalized)
    }
}

fn validate_custom_url(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidConfig(
            "custom DoH URL must not be empty".to_owned(),
        ));
    }
    if trimmed.len() > MAX_CUSTOM_URL_LEN {
        return Err(CoreError::InvalidConfig(format!(
            "custom DoH URL exceeds {MAX_CUSTOM_URL_LEN} characters"
        )));
    }
    Ok(trimmed)
}
