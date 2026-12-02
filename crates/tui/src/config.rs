use std::path::{Path, PathBuf};

use clap::Parser;
use serde::Deserialize;
use thiserror::Error;

use crate::theme::ThemePreset;

const DEFAULT_POLL_MS: u64 = 1000;

#[derive(Debug, Parser)]
#[command(name = "gpuq", about = "Terminal UI client for the gpuq job queue")]
pub struct CliArgs {
    /// API base URL (e.g. https://gpuq.example.com or http://localhost:8080)
    #[arg(long, env = "GPUQ_API")]
    pub api: Option<String>,

    /// Bearer API token
    #[arg(long, env = "GPUQ_TOKEN")]
    pub token: Option<String>,

    /// Path to config file (TOML or KEY=VALUE)
    #[arg(long, env = "GPUQ_CONFIG")]
    pub config: Option<PathBuf>,

    /// Skip TLS certificate verification (for self-signed homelab certs)
    #[arg(long)]
    pub insecure: bool,

    /// Directory where downloaded job results are saved locally
    #[arg(long, env = "GPUQ_OUT_DIR")]
    pub results_dir: Option<PathBuf>,

    /// Queue and worker poll interval in milliseconds
    #[arg(long)]
    pub poll_ms: Option<u64>,

    /// Do not automatically run `kubectl port-forward` for http://localhost:PORT
    #[arg(long, env = "GPUQ_NO_PORT_FORWARD")]
    pub no_port_forward: bool,

    /// Color theme preset (catppuccin-mocha, catppuccin-latte, tokyo-night,
    /// solarized-osaka, dracula, nord, gruvbox)
    #[arg(long, env = "GPUQ_THEME")]
    pub theme: Option<String>,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid TOML config in {path}: {source}")]
    Toml {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error(
        "missing {field}; run `make login` (or configure ~/.config/gpuq/config.toml or GPUQ_API + GPUQ_TOKEN)"
    )]
    MissingField { field: &'static str },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiConfig {
    pub api_url: String,
    pub api_token: String,
    pub insecure_tls: bool,
    pub no_port_forward: bool,
    pub results_dir: PathBuf,
    pub poll_interval_ms: u64,
    pub theme: ThemePreset,
    pub config_source: Option<PathBuf>,
    pub theme_save_path: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
struct TomlFile {
    #[serde(alias = "api")]
    api_url: Option<String>,
    #[serde(alias = "token")]
    api_token: Option<String>,
    insecure_tls: Option<bool>,
    no_port_forward: Option<bool>,
    results_dir: Option<String>,
    poll_interval_ms: Option<u64>,
    theme: Option<String>,
}

#[derive(Debug, Default)]
struct FileConfig {
    api_url: Option<String>,
    api_token: Option<String>,
    insecure_tls: Option<bool>,
    no_port_forward: Option<bool>,
    results_dir: Option<String>,
    poll_interval_ms: Option<u64>,
    theme: Option<String>,
}

impl FileConfig {
    fn merge_over(self, fallback: Self) -> Self {
        Self {
            api_url: self.api_url.or(fallback.api_url),
            api_token: self.api_token.or(fallback.api_token),
            insecure_tls: self.insecure_tls.or(fallback.insecure_tls),
            no_port_forward: self.no_port_forward.or(fallback.no_port_forward),
            results_dir: self.results_dir.or(fallback.results_dir),
            poll_interval_ms: self.poll_interval_ms.or(fallback.poll_interval_ms),
            theme: self.theme.or(fallback.theme),
        }
    }
}

fn parse_kv_config(raw: &str) -> FileConfig {
    let mut cfg = FileConfig::default();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = trim_matching_quotes(v.trim());
        if val.is_empty() {
            continue;
        }
        match key {
            "GPUQ_API" => cfg.api_url = Some(val.to_string()),
            "GPUQ_TOKEN" => cfg.api_token = Some(val.to_string()),
            "GPUQ_CURL_OPTS" => {
                if has_insecure_flag(val) {
                    cfg.insecure_tls = Some(true);
                }
            }
            "GPUQ_INSECURE" => {
                cfg.insecure_tls = Some(is_truthy(val));
            }
            "GPUQ_NO_PORT_FORWARD" => {
                cfg.no_port_forward = Some(is_truthy(val));
            }
            "GPUQ_OUT_DIR" => cfg.results_dir = Some(val.to_string()),
            _ => {}
        }
    }
    cfg
}

fn trim_matching_quotes(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn has_insecure_flag(opts: &str) -> bool {
    opts.split_whitespace()
        .any(|tok| tok == "-k" || tok == "--insecure")
}

fn is_truthy(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn load_config_file(path: &Path) -> Result<FileConfig, ConfigError> {
    let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    if path.extension().and_then(|e| e.to_str()) == Some("toml") {
        let parsed: TomlFile = toml::from_str(&raw).map_err(|source| ConfigError::Toml {
            path: path.to_path_buf(),
            source,
        })?;
        return Ok(FileConfig {
            api_url: parsed.api_url,
            api_token: parsed.api_token,
            insecure_tls: parsed.insecure_tls,
            no_port_forward: parsed.no_port_forward,
            results_dir: parsed.results_dir,
            poll_interval_ms: parsed.poll_interval_ms,
            theme: parsed.theme,
        });
    }
    // Explicit or extensionless `config` files can be either KEY=VALUE (gpuq-login.sh) or TOML.
    if let Ok(parsed) = toml::from_str::<TomlFile>(&raw) {
        if parsed.api_url.is_some()
            || parsed.api_token.is_some()
            || parsed.insecure_tls.is_some()
            || parsed.no_port_forward.is_some()
            || parsed.results_dir.is_some()
            || parsed.poll_interval_ms.is_some()
            || parsed.theme.is_some()
        {
            return Ok(FileConfig {
                api_url: parsed.api_url,
                api_token: parsed.api_token,
                insecure_tls: parsed.insecure_tls,
                no_port_forward: parsed.no_port_forward,
                results_dir: parsed.results_dir,
                poll_interval_ms: parsed.poll_interval_ms,
                theme: parsed.theme,
            });
        }
    }
    Ok(parse_kv_config(&raw))
}

fn expand_tilde(path: &str, home: Option<&Path>) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home {
            return home.join(rest);
        }
    } else if path == "~" {
        if let Some(home) = home {
            return home.to_path_buf();
        }
    }
    PathBuf::from(path)
}

impl TuiConfig {
    /// Load configuration from CLI flags, environment variables, `~/.config/gpuq/config.toml`,
    /// and `~/.config/gpuq/config` (written by `scripts/gpuq-login.sh`).
    pub fn load(args: &CliArgs) -> Result<Self, ConfigError> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let env_curl_opts = std::env::var("GPUQ_CURL_OPTS").ok();
        let env_insecure = std::env::var("GPUQ_INSECURE").ok();
        Self::resolve(
            args,
            home.as_deref(),
            xdg.as_deref(),
            env_curl_opts.as_deref(),
            env_insecure.as_deref(),
        )
    }

    fn resolve(
        args: &CliArgs,
        home: Option<&Path>,
        xdg_config_home: Option<&Path>,
        env_curl_opts: Option<&str>,
        env_insecure: Option<&str>,
    ) -> Result<Self, ConfigError> {
        let config_dir = xdg_config_home
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".config")))
            .map(|base| base.join("gpuq"));

        let mut file_cfg = FileConfig::default();
        let mut used_source = None;

        if let Some(explicit) = &args.config {
            file_cfg = load_config_file(explicit)?;
            used_source = Some(explicit.clone());
        } else if let Some(dir) = &config_dir {
            let toml_path = dir.join("config.toml");
            let kv_path = dir.join("config");
            if toml_path.exists() {
                file_cfg = load_config_file(&toml_path)?;
                used_source = Some(toml_path);
            }
            if kv_path.exists() {
                let kv_cfg = load_config_file(&kv_path)?;
                file_cfg = file_cfg.merge_over(kv_cfg);
                if used_source.is_none() {
                    used_source = Some(kv_path);
                }
            }
        }

        let api_url = args
            .api
            .clone()
            .or(file_cfg.api_url)
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .ok_or(ConfigError::MissingField {
                field: "API URL (api_url / GPUQ_API)",
            })?;

        let api_token = args
            .token
            .clone()
            .or(file_cfg.api_token)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or(ConfigError::MissingField {
                field: "API token (api_token / GPUQ_TOKEN)",
            })?;

        let env_wants_insecure =
            env_curl_opts.is_some_and(has_insecure_flag) || env_insecure.is_some_and(is_truthy);
        let insecure_tls =
            args.insecure || env_wants_insecure || file_cfg.insecure_tls.unwrap_or(false);
        let no_port_forward = args.no_port_forward || file_cfg.no_port_forward.unwrap_or(false);

        let default_results = home
            .map(|h| h.join("gpuq-results"))
            .unwrap_or_else(|| PathBuf::from("gpuq-results"));
        let results_dir = args
            .results_dir
            .clone()
            .or_else(|| {
                file_cfg
                    .results_dir
                    .as_deref()
                    .map(|p| expand_tilde(p, home))
            })
            .unwrap_or(default_results);

        let poll_interval_ms = args
            .poll_ms
            .or(file_cfg.poll_interval_ms)
            .unwrap_or(DEFAULT_POLL_MS)
            .clamp(250, 60_000);

        let theme = args
            .theme
            .as_deref()
            .or(file_cfg.theme.as_deref())
            .and_then(ThemePreset::from_name)
            .unwrap_or_default();

        let theme_save_path = args
            .config
            .as_deref()
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
            .map(PathBuf::from)
            .or_else(|| config_dir.map(|dir| dir.join("config.toml")));

        Ok(Self {
            api_url,
            api_token,
            insecure_tls,
            no_port_forward,
            results_dir,
            poll_interval_ms,
            theme,
            config_source: used_source,
            theme_save_path,
        })
    }
}

/// Persist the selected UI theme to `config.toml` without disturbing other settings or comments.
pub fn save_theme_to_config(path: &Path, preset: ThemePreset) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existing = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    std::fs::write(path, upsert_toml_theme(&existing, preset))
}

fn upsert_toml_theme(existing: &str, preset: ThemePreset) -> String {
    let theme_line = format!("theme = \"{}\"", preset.slug());
    let mut out = Vec::new();
    let mut replaced = false;
    let mut in_top_level = true;

    for line in existing.lines() {
        let trimmed = line.trim();
        if in_top_level && trimmed.starts_with('[') {
            if !replaced {
                out.push(theme_line.clone());
                replaced = true;
            }
            in_top_level = false;
        } else if in_top_level && !trimmed.starts_with('#') {
            if let Some((key, _)) = trimmed.split_once('=') {
                if key.trim() == "theme" {
                    if !replaced {
                        out.push(theme_line.clone());
                        replaced = true;
                    }
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }

    if !replaced {
        out.push(theme_line);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_args() -> CliArgs {
        CliArgs {
            api: None,
            token: None,
            config: None,
            insecure: false,
            results_dir: None,
            poll_ms: None,
            no_port_forward: false,
            theme: None,
        }
    }

    #[test]
    fn loads_kv_config_from_login_script() {
        let dir = std::env::temp_dir().join(format!("gpuq-cfg-kv-{}", uuid::Uuid::new_v4()));
        let gpuq_dir = dir.join("gpuq");
        std::fs::create_dir_all(&gpuq_dir).unwrap();
        std::fs::write(
            gpuq_dir.join("config"),
            "GPUQ_API=https://gpuq.zahaan.online/\nGPUQ_TOKEN=secret-token-123456\nGPUQ_CURL_OPTS=-k\n",
        )
        .unwrap();

        let cfg = TuiConfig::resolve(&empty_args(), Some(&dir), Some(&dir), None, None).unwrap();
        assert_eq!(cfg.api_url, "https://gpuq.zahaan.online");
        assert_eq!(cfg.api_token, "secret-token-123456");
        assert!(cfg.insecure_tls);
        assert_eq!(cfg.results_dir, dir.join("gpuq-results"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toml_and_cli_override_kv_config() {
        let dir = std::env::temp_dir().join(format!("gpuq-cfg-toml-{}", uuid::Uuid::new_v4()));
        let gpuq_dir = dir.join("gpuq");
        std::fs::create_dir_all(&gpuq_dir).unwrap();
        std::fs::write(
            gpuq_dir.join("config"),
            "GPUQ_API=http://old:8080\nGPUQ_TOKEN=old-token\n",
        )
        .unwrap();
        std::fs::write(
            gpuq_dir.join("config.toml"),
            "api_url = \"https://gpuq.zahaan.online\"\nresults_dir = \"~/custom-out\"\npoll_interval_ms = 500\n",
        )
        .unwrap();

        let mut args = empty_args();
        args.token = Some("cli-token-9999".into());

        let cfg = TuiConfig::resolve(&args, Some(&dir), Some(&dir), None, None).unwrap();
        assert_eq!(cfg.api_url, "https://gpuq.zahaan.online");
        assert_eq!(cfg.api_token, "cli-token-9999");
        assert_eq!(cfg.results_dir, dir.join("custom-out"));
        assert_eq!(cfg.poll_interval_ms, 500);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_credentials_reports_helpful_error() {
        let dir = std::env::temp_dir().join(format!("gpuq-cfg-empty-{}", uuid::Uuid::new_v4()));
        let err =
            TuiConfig::resolve(&empty_args(), Some(&dir), Some(&dir), None, None).unwrap_err();
        assert!(err.to_string().contains("make login"));
    }

    #[test]
    fn saves_theme_preserving_existing_entries() {
        let dir = std::env::temp_dir().join(format!("gpuq-cfg-save-{}", uuid::Uuid::new_v4()));
        let toml_path = dir.join("gpuq").join("config.toml");
        save_theme_to_config(&toml_path, ThemePreset::SolarizedOsaka).unwrap();
        let content = std::fs::read_to_string(&toml_path).unwrap();
        assert_eq!(content, "theme = \"solarized-osaka\"\n");

        std::fs::write(
            &toml_path,
            concat!(
                "# my config\n",
                "api_url = \"https://gpuq.zahaan.online\"\n",
                "api_token = \"tok-1234\"\n",
                "theme = \"nord\"\n",
            ),
        )
        .unwrap();
        save_theme_to_config(&toml_path, ThemePreset::TokyoNight).unwrap();
        let updated = std::fs::read_to_string(&toml_path).unwrap();
        assert!(updated.contains("# my config\n"));
        assert!(updated.contains("theme = \"tokyo-night\"\n"));
        assert!(!updated.contains("nord"));

        let cfg = TuiConfig::resolve(&empty_args(), Some(&dir), Some(&dir), None, None).unwrap();
        assert_eq!(cfg.theme, ThemePreset::TokyoNight);
        assert_eq!(cfg.theme_save_path.as_deref(), Some(toml_path.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inserts_theme_before_toml_sections() {
        let input = "api_url = \"http://localhost:8080\"\n[extra]\ntheme = \"ignore\"\n";
        let out = upsert_toml_theme(input, ThemePreset::CatppuccinLatte);
        assert_eq!(
            out,
            concat!(
                "api_url = \"http://localhost:8080\"\n",
                "theme = \"catppuccin-latte\"\n",
                "[extra]\n",
                "theme = \"ignore\"\n",
            )
        );
    }

    #[test]
    fn parses_no_port_forward_from_toml_and_kv() {
        let dir = std::env::temp_dir().join(format!("gpuq-cfg-nopf-{}", uuid::Uuid::new_v4()));
        let kv_path = dir.join("config");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &kv_path,
            "GPUQ_API=http://localhost:8080\nGPUQ_TOKEN=secret\nGPUQ_NO_PORT_FORWARD=1\n",
        )
        .unwrap();
        let mut args = empty_args();
        args.config = Some(kv_path);
        let cfg = TuiConfig::resolve(&args, Some(&dir), Some(&dir), None, None).unwrap();
        assert!(cfg.no_port_forward);

        let toml_path = dir.join("config.toml");
        std::fs::write(
            &toml_path,
            "api_url = \"http://localhost:8080\"\napi_token = \"secret\"\nno_port_forward = true\n",
        )
        .unwrap();
        args.config = Some(toml_path);
        let cfg = TuiConfig::resolve(&args, Some(&dir), Some(&dir), None, None).unwrap();
        assert!(cfg.no_port_forward);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
