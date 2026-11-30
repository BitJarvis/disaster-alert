use anyhow::{Context, Result, bail};
use std::env;
use std::fmt;
use std::path::{Path, PathBuf};
use url::{Host, Url};
use zeroize::Zeroizing;

const DEFAULT_DB_PATH: &str = "./data/disaster-alert.fjall";
const LEGACY_DEFAULT_DB_PATH: &str = "./data/disaster-alert.db";
/// Jian Project 默认主 WebSocket 聚合地址
pub(crate) const DEFAULT_JIAN_PRIMARY_WEBSOCKET_URL: &str = "wss://api.sismotide.top/all";
/// Jian Project 默认备用 WebSocket 聚合地址
pub(crate) const DEFAULT_JIAN_BACKUP_WEBSOCKET_URL: &str = "wss://api.jianproject.cloud/all";
/// Jian Project 默认主鉴权服务地址
pub(crate) const DEFAULT_JIAN_PRIMARY_AUTH_URL: &str = "https://auth.sismotide.top";
/// Jian Project 默认备用鉴权服务地址
pub(crate) const DEFAULT_JIAN_BACKUP_AUTH_URL: &str = "https://auth.jianproject.cloud";
/// Jian Project 长期 Token 持久化默认文件名（存放在 `DB_PATH` 同级目录）
const DEFAULT_JIAN_TOKEN_FILENAME: &str = "jian-project-token.json";

/// Jian Project 主备服务器连接偏好
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum JianServerPreference {
    /// 自动模式：优先主服，断线或连接失败后自动切换至对端并维持可用连接
    #[default]
    Auto,
    /// 主服优先：每轮连接均优先尝试主服，主服失败时即时回退到备服
    PrimaryFirst,
    /// 备服优先：每轮连接均优先尝试备服，备服失败时即时回退到主服
    BackupFirst,
}

impl JianServerPreference {
    /// 返回稳定字符串表示，便于日志与配置展示
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::PrimaryFirst => "primary_first",
            Self::BackupFirst => "backup_first",
        }
    }

    /// 从环境变量文本解析主备偏好
    pub(crate) fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "primary" | "primary_first" | "primary-first" => Ok(Self::PrimaryFirst),
            "backup" | "backup_first" | "backup-first" => Ok(Self::BackupFirst),
            other => bail!(
                "invalid JIAN_SERVER_PREFERENCE={other:?}, expected auto | primary_first | backup_first"
            ),
        }
    }
}

/// 从当前工作目录加载 `.env` 文件；进程已有环境变量优先级更高
pub(crate) fn load_dotenv() -> Result<Option<PathBuf>> {
    let path = PathBuf::from(".env");
    match dotenvy::from_path(&path) {
        Ok(()) => Ok(Some(path)),
        Err(error) if error.not_found() => Ok(None),
        Err(error) => Err(error).context("failed to read .env"),
    }
}

/// 应用全局运行配置
#[derive(Debug)]
pub(crate) struct Config {
    pub(crate) instance_terms_accepted: bool,
    pub(crate) server_host: String,
    pub(crate) server_port: u16,
    pub(crate) shutdown_timeout_seconds: u64,
    pub(crate) allowed_origins: Vec<String>,
    pub(crate) db_path: String,
    /// 有序、已规范化的 Bark 服务根地址白名单
    pub(crate) bark_url_allowlist: Vec<String>,
    pub(crate) bark_sound: Option<String>,
    pub(crate) bark_volume: u8,
    pub(crate) bark_group: String,
    pub(crate) bark_call: bool,
    /// 可选 Bark 通知图标 HTTPS 地址（用于推送体中的 `icon` 字段）
    pub(crate) bark_icon_url: Option<String>,
    /// 单次 Bark 推送 HTTP 请求超时秒数（默认 8 秒，范围 `1..=60`；地震倒计时仍保持短超时）
    pub(crate) bark_timeout_seconds: u64,
    /// 同一订阅连续收到 Bark 明确 `device token invalid` / `failed to get device token` 400 错误达到该次数后自动注销订阅（0 表示关闭，范围 `0..=100`）
    pub(crate) bark_auto_prune_invalid_after: u32,
    pub(crate) alert_detail_base_url: String,
    pub(crate) alert_signing_key: SecretString,
    pub(crate) incident_retention_days: u64,
    pub(crate) delivery_ledger_retention_days: u64,
    pub(crate) operation_retention_days: u64,
    pub(crate) notification_context_retention_days: u64,
    /// 是否启用历史 FAN Studio 通道（上游多源已停运，默认关闭）
    pub(crate) fanstudio_enabled: bool,
    /// 是否启用 Huania 直连 ICL 轮询通道（默认开启；海外部署跨境超时时可设为 `false` 关闭）
    pub(crate) huania_enabled: bool,
    /// Huania 地震预警 HTTP 轮询间隔秒数（默认 1 秒，范围 `1..=60`）
    pub(crate) huania_poll_seconds: u64,
    /// 是否启用 Jian Project 多源通道（默认开启）
    pub(crate) jian_enabled: bool,
    /// Jian Project 主 WebSocket 聚合地址（必须使用 `/all` 路径）
    pub(crate) jian_primary_websocket_url: String,
    /// Jian Project 备用 WebSocket 聚合地址（留空表示不启用备用节点）
    pub(crate) jian_backup_websocket_url: Option<String>,
    /// Jian Project 主备服务器连接偏好
    pub(crate) jian_server_preference: JianServerPreference,
    /// Jian Project 主鉴权服务根地址（用于登录密钥兑换及主服访问令牌刷新）
    pub(crate) jian_primary_auth_url: String,
    /// Jian Project 备用鉴权服务根地址（用于备服访问令牌刷新）
    pub(crate) jian_backup_auth_url: String,
    /// Jian Project 长期 Token（`rt_...`，有效期约 180 天，内存自动清零）
    pub(crate) jian_refresh_token: Option<SecretString>,
    /// Jian Project 一次性登录密钥（`lk_...`，首次启动自动兑换为 `rt_...` 并落盘）
    pub(crate) jian_login_key: Option<SecretString>,
    /// Jian Project 长期 Token 本地持久化文件路径
    pub(crate) jian_token_store_path: PathBuf,
    /// Jian Project 活跃台风 HTTP 轮询间隔秒数（0 表示关闭；非 0 须 >= 10）
    pub(crate) jian_typhoon_poll_seconds: u64,
    pub(crate) reconnect_min_seconds: u64,
    pub(crate) reconnect_max_seconds: u64,
    pub(crate) push_updates: bool,
    pub(crate) update_min_report_gap: u32,
    pub(crate) ignore_training: bool,
    pub(crate) ignore_cancel: bool,
    pub(crate) p_wave_km_s: f64,
    pub(crate) s_wave_km_s: f64,
    pub(crate) stale_origin_seconds: i64,
    /// 并发推送的最大数量
    pub(crate) max_concurrent_notifications: usize,
    /// HTTP 连接池大小
    pub(crate) http_pool_size: usize,
    pub(crate) reverse_geocoding_enabled: bool,
    pub(crate) reverse_geocoding_url: String,
}

impl Config {
    /// 从环境变量加载配置并执行启动期严格校验
    pub(crate) fn from_env() -> Result<Self> {
        let adaptive_concurrency = std::thread::available_parallelism()
            .map_or(32, |threads| threads.get().saturating_mul(16))
            .clamp(16, 256);
        let db_path = configured_db_path()?;
        let jian_token_store_path = env_optional_string("JIAN_TOKEN_STORE_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_jian_token_store_path(&db_path));
        let jian_backup_websocket_url = match env::var("JIAN_BACKUP_WEBSOCKET_URL") {
            Ok(value) => {
                let trimmed = value.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
            Err(env::VarError::NotPresent) => Some(DEFAULT_JIAN_BACKUP_WEBSOCKET_URL.to_string()),
            Err(error) => {
                return Err(error).context("failed to read JIAN_BACKUP_WEBSOCKET_URL");
            }
        };
        let jian_primary_auth_url = normalize_http_base_url(
            "JIAN_PRIMARY_AUTH_URL",
            &env_string("JIAN_PRIMARY_AUTH_URL", DEFAULT_JIAN_PRIMARY_AUTH_URL),
        )?;
        let jian_backup_auth_url = normalize_http_base_url(
            "JIAN_BACKUP_AUTH_URL",
            &env_string("JIAN_BACKUP_AUTH_URL", DEFAULT_JIAN_BACKUP_AUTH_URL),
        )?;
        let jian_server_preference = match env::var("JIAN_SERVER_PREFERENCE") {
            Ok(value) => JianServerPreference::parse(&value)?,
            Err(env::VarError::NotPresent) => JianServerPreference::Auto,
            Err(error) => return Err(error).context("failed to read JIAN_SERVER_PREFERENCE"),
        };

        let config = Self {
            instance_terms_accepted: env_bool("INSTANCE_TERMS_ACCEPTED", false)?,
            server_host: env_string("SERVER_HOST", "0.0.0.0"),
            server_port: env_parse("SERVER_PORT", 30010)?,
            shutdown_timeout_seconds: env_parse("SHUTDOWN_TIMEOUT_SECONDS", 15)?,
            allowed_origins: env_list("ALLOWED_ORIGINS"),
            db_path,
            bark_url_allowlist: bark_url_allowlist()?,
            bark_sound: env_optional_string("BARK_SOUND"),
            bark_volume: env_parse("BARK_VOLUME", 10)?,
            bark_group: env_string("BARK_GROUP", "灾害预警"),
            bark_call: env_bool("BARK_CALL", true)?,
            bark_icon_url: env_optional_string("BARK_ICON_URL"),
            bark_timeout_seconds: env_parse("BARK_TIMEOUT_SECONDS", 8)?,
            bark_auto_prune_invalid_after: env_parse("BARK_AUTO_PRUNE_INVALID_AFTER", 0)?,
            alert_detail_base_url: required_env_string("ALERT_DETAIL_BASE_URL")?,
            alert_signing_key: required_env_secret("ALERT_SIGNING_KEY")?,
            incident_retention_days: env_parse("INCIDENT_RETENTION_DAYS", 180)?,
            delivery_ledger_retention_days: env_parse("DELIVERY_LEDGER_RETENTION_DAYS", 180)?,
            operation_retention_days: env_parse("OPERATION_RETENTION_DAYS", 7)?,
            notification_context_retention_days: env_parse(
                "NOTIFICATION_CONTEXT_RETENTION_DAYS",
                365,
            )?,
            fanstudio_enabled: env_bool("FANSTUDIO_ENABLED", false)?,
            huania_enabled: env_bool("HUANIA_ENABLED", true)?,
            huania_poll_seconds: env_parse("HUANIA_POLL_SECONDS", 1)?,
            jian_enabled: env_bool("JIAN_ENABLED", true)?,
            jian_primary_websocket_url: env_string(
                "JIAN_PRIMARY_WEBSOCKET_URL",
                DEFAULT_JIAN_PRIMARY_WEBSOCKET_URL,
            )
            .trim()
            .to_string(),
            jian_backup_websocket_url,
            jian_server_preference,
            jian_primary_auth_url,
            jian_backup_auth_url,
            jian_refresh_token: env_optional_secret("JIAN_REFRESH_TOKEN")?,
            jian_login_key: env_optional_secret("JIAN_LOGIN_KEY")?,
            jian_token_store_path,
            jian_typhoon_poll_seconds: env_parse("JIAN_TYPHOON_POLL_SECONDS", 120)?,
            reconnect_min_seconds: env_parse("RECONNECT_MIN_SECONDS", 1)?,
            reconnect_max_seconds: env_parse("RECONNECT_MAX_SECONDS", 30)?,
            push_updates: env_bool("PUSH_UPDATES", false)?,
            update_min_report_gap: env_parse("UPDATE_MIN_REPORT_GAP", 1)?,
            ignore_training: env_bool("IGNORE_TRAINING", true)?,
            ignore_cancel: env_bool("IGNORE_CANCEL", false)?,
            p_wave_km_s: env_parse("P_WAVE_KM_S", 6.0)?,
            s_wave_km_s: env_parse("S_WAVE_KM_S", 3.5)?,
            stale_origin_seconds: env_parse("STALE_ORIGIN_SECONDS", 600)?,
            max_concurrent_notifications: env_parse(
                "MAX_CONCURRENT_NOTIFICATIONS",
                adaptive_concurrency,
            )?,
            http_pool_size: env_parse("HTTP_POOL_SIZE", adaptive_concurrency)?,
            reverse_geocoding_enabled: env_bool("REVERSE_GEOCODING_ENABLED", true)?,
            reverse_geocoding_url: env_string(
                "REVERSE_GEOCODING_URL",
                "https://nominatim.openstreetmap.org/reverse",
            ),
        };
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.jian_enabled {
            validate_websocket_url(
                "JIAN_PRIMARY_WEBSOCKET_URL",
                &self.jian_primary_websocket_url,
                Some("/all"),
            )?;
            if let Some(backup_url) = &self.jian_backup_websocket_url {
                validate_websocket_url("JIAN_BACKUP_WEBSOCKET_URL", backup_url, Some("/all"))?;
            }
            validate_http_url("JIAN_PRIMARY_AUTH_URL", &self.jian_primary_auth_url)?;
            validate_http_url("JIAN_BACKUP_AUTH_URL", &self.jian_backup_auth_url)?;
            if let Some(token) = &self.jian_refresh_token {
                validate_jian_credential("JIAN_REFRESH_TOKEN", token.expose(), "rt_")?;
            }
            if let Some(login_key) = &self.jian_login_key {
                validate_jian_credential("JIAN_LOGIN_KEY", login_key.expose(), "lk_")?;
            }
            if self.jian_typhoon_poll_seconds != 0 && self.jian_typhoon_poll_seconds < 10 {
                bail!("JIAN_TYPHOON_POLL_SECONDS must be 0 or >= 10");
            }
        }
        if self.reconnect_min_seconds == 0 {
            bail!("RECONNECT_MIN_SECONDS must be greater than 0");
        }
        if self.shutdown_timeout_seconds == 0 || self.shutdown_timeout_seconds > 300 {
            bail!("SHUTDOWN_TIMEOUT_SECONDS must be in 1..=300");
        }
        if self.db_path.trim().is_empty() {
            bail!("DB_PATH must not be empty");
        }
        if self.reconnect_min_seconds > self.reconnect_max_seconds {
            bail!("RECONNECT_MIN_SECONDS must be <= RECONNECT_MAX_SECONDS");
        }
        if !(self.p_wave_km_s.is_finite() && self.p_wave_km_s > 0.0) {
            bail!("P_WAVE_KM_S must be a finite positive number");
        }
        if !(self.s_wave_km_s.is_finite() && self.s_wave_km_s > 0.0) {
            bail!("S_WAVE_KM_S must be a finite positive number");
        }
        if self.stale_origin_seconds < 0 {
            bail!("STALE_ORIGIN_SECONDS must be >= 0");
        }
        if self.max_concurrent_notifications == 0 || self.max_concurrent_notifications > 10_000 {
            bail!("MAX_CONCURRENT_NOTIFICATIONS must be in 1..=10000");
        }
        if self.http_pool_size == 0 || self.http_pool_size > 10_000 {
            bail!("HTTP_POOL_SIZE must be in 1..=10000");
        }
        if self.bark_volume > 10 {
            bail!("BARK_VOLUME must be in 0..=10");
        }
        if self.bark_group.chars().count() > 80 {
            bail!("BARK_GROUP must contain at most 80 characters");
        }
        if self.bark_sound.as_ref().is_some_and(|sound| {
            sound.is_empty()
                || sound.len() > 64
                || !sound
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        }) {
            bail!("BARK_SOUND must contain 1..=64 URL-safe ASCII characters");
        }
        if self.bark_url_allowlist.is_empty() {
            bail!("BARK_URL_ALLOWLIST must contain at least one URL");
        }
        if let Some(icon_url) = &self.bark_icon_url {
            validate_http_url("BARK_ICON_URL", icon_url)?;
        }
        if self.bark_timeout_seconds == 0 || self.bark_timeout_seconds > 60 {
            bail!("BARK_TIMEOUT_SECONDS must be in 1..=60");
        }
        if self.bark_auto_prune_invalid_after > 100 {
            bail!("BARK_AUTO_PRUNE_INVALID_AFTER must be in 0..=100");
        }
        if self.huania_poll_seconds == 0 || self.huania_poll_seconds > 60 {
            bail!("HUANIA_POLL_SECONDS must be in 1..=60");
        }
        validate_public_base_url("ALERT_DETAIL_BASE_URL", &self.alert_detail_base_url)?;
        if self.incident_retention_days == 0 || self.incident_retention_days > 3_650 {
            bail!("INCIDENT_RETENTION_DAYS must be in 1..=3650");
        }
        if self.delivery_ledger_retention_days == 0 || self.delivery_ledger_retention_days > 3_650 {
            bail!("DELIVERY_LEDGER_RETENTION_DAYS must be in 1..=3650");
        }
        if self.delivery_ledger_retention_days < self.incident_retention_days {
            bail!("DELIVERY_LEDGER_RETENTION_DAYS must be >= INCIDENT_RETENTION_DAYS");
        }
        if self.operation_retention_days == 0 || self.operation_retention_days > 365 {
            bail!("OPERATION_RETENTION_DAYS must be in 1..=365");
        }
        if self.notification_context_retention_days == 0
            || self.notification_context_retention_days > 3_650
        {
            bail!("NOTIFICATION_CONTEXT_RETENTION_DAYS must be in 1..=3650");
        }
        if self.reverse_geocoding_enabled {
            validate_http_url("REVERSE_GEOCODING_URL", &self.reverse_geocoding_url)?;
        }
        Ok(())
    }
}

/// 内存自动清零且 `Debug` 自动脱敏的敏感凭据字符串包装
pub(crate) struct SecretString(Zeroizing<String>);

impl SecretString {
    #[cfg(test)]
    pub(crate) fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    pub(crate) fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

/// 根据数据库目录推导默认的 Jian Project 长期令牌持久化路径
fn default_jian_token_store_path(db_path: &str) -> PathBuf {
    let db = Path::new(db_path);
    match db.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(DEFAULT_JIAN_TOKEN_FILENAME),
        _ => PathBuf::from(DEFAULT_JIAN_TOKEN_FILENAME),
    }
}

/// 校验并规范化 HTTP(S) 基础根地址（去除尾部斜杠）
fn normalize_http_base_url(name: &str, value: &str) -> Result<String> {
    let trimmed = value.trim();
    validate_http_url(name, trimmed)?;
    Ok(trimmed.trim_end_matches('/').to_string())
}

/// 校验 Jian Project 凭证前缀与字符合法性，避免误把短期令牌或登录密钥填错字段导致触发封禁
fn validate_jian_credential(name: &str, value: &str, expected_prefix: &str) -> Result<()> {
    if !value.starts_with(expected_prefix)
        || value.len() <= expected_prefix.len()
        || value
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        bail!(
            "{name} must start with {expected_prefix:?} and contain no whitespace or control characters"
        );
    }
    Ok(())
}

fn validate_public_base_url(name: &str, value: &str) -> Result<()> {
    if value.len() > 512 {
        bail!("{name} must contain at most 512 bytes");
    }
    let parsed = Url::parse(value).with_context(|| format!("invalid {name}"))?;
    let secure_scheme = parsed.scheme() == "https"
        || parsed.scheme() == "http" && parsed.host().is_some_and(host_is_loopback);
    if !secure_scheme
        || parsed.host_str().is_none()
        || parsed.username() != ""
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        bail!(
            "{name} must use HTTPS (HTTP is allowed only for loopback) and contain no credentials, query, or fragment"
        );
    }
    Ok(())
}

fn host_is_loopback(host: Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    }
}

fn validate_http_url(name: &str, value: &str) -> Result<()> {
    let parsed = Url::parse(value).with_context(|| format!("invalid {name}"))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || parsed.username() != ""
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        bail!("{name} must be an HTTP(S) URL without credentials, query, or fragment");
    }
    Ok(())
}

/// 校验 WS(S) WebSocket 端点地址与必备路径（如 `/all`）
fn validate_websocket_url(name: &str, value: &str, required_path: Option<&str>) -> Result<()> {
    let parsed = Url::parse(value).with_context(|| format!("invalid {name}"))?;
    if !matches!(parsed.scheme(), "ws" | "wss")
        || parsed.host_str().is_none()
        || parsed.username() != ""
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        bail!("{name} must be a WS(S) URL without credentials, query, or fragment");
    }
    if required_path.is_some_and(|path| parsed.path() != path) {
        bail!("{name} must use the /all endpoint");
    }
    Ok(())
}

fn bark_url_allowlist() -> Result<Vec<String>> {
    let raw = env::var("BARK_URL_ALLOWLIST").unwrap_or_else(|_| "https://api.day.app".to_string());
    let mut urls = Vec::new();

    for entry in raw
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let normalized = normalize_bark_url(entry)
            .with_context(|| format!("invalid BARK_URL_ALLOWLIST entry {entry:?}"))?;
        if !urls.contains(&normalized) {
            urls.push(normalized);
        }
    }

    if urls.is_empty() {
        bail!("BARK_URL_ALLOWLIST must contain at least one URL");
    }
    Ok(urls)
}

pub(crate) fn normalize_bark_url(value: &str) -> Result<String> {
    let parsed = Url::parse(value.trim()).context("must be an absolute URL")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || parsed.username() != ""
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        bail!("must be an HTTP(S) URL without credentials, query, or fragment");
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

fn env_string(name: &str, default: &str) -> String {
    env::var(name).unwrap_or_else(|_| default.to_string())
}

fn env_optional_string(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_optional_secret(name: &str) -> Result<Option<SecretString>> {
    match env::var(name) {
        Ok(raw) => {
            let mut raw = Zeroizing::new(raw);
            let trimmed = Zeroizing::new(raw.trim().to_string());
            raw.clear();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(SecretString(trimmed)))
            }
        }
        Err(env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error).with_context(|| format!("failed to read {name}")),
    }
}

fn configured_db_path() -> Result<String> {
    match env::var("DB_PATH") {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => {
            if !std::path::Path::new(DEFAULT_DB_PATH).exists()
                && std::path::Path::new(LEGACY_DEFAULT_DB_PATH).exists()
            {
                bail!(
                    "legacy database {LEGACY_DEFAULT_DB_PATH} exists while the Fjall target \
                     {DEFAULT_DB_PATH} does not; run disaster-alert-migrate and set DB_PATH to \
                     the generated Fjall directory"
                );
            }
            Ok(DEFAULT_DB_PATH.to_string())
        }
        Err(error) => Err(error).context("failed to read DB_PATH"),
    }
}

fn required_env_string(name: &str) -> Result<String> {
    let value = env::var(name).with_context(|| format!("{name} is required"))?;
    let value = value.trim().to_string();
    if value.is_empty() {
        bail!("{name} cannot be empty");
    }
    Ok(value)
}

fn required_env_secret(name: &str) -> Result<SecretString> {
    let mut value = Zeroizing::new(env::var(name).with_context(|| format!("{name} is required"))?);
    let trimmed = Zeroizing::new(value.trim().to_string());
    value.clear();
    if trimmed.is_empty() {
        bail!("{name} cannot be empty");
    }
    Ok(SecretString(trimmed))
}

fn env_list(name: &str) -> Vec<String> {
    env::var(name)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn env_parse<T>(name: &str, default: T) -> Result<T>
where
    T: std::str::FromStr + Copy,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    match env::var(name) {
        Ok(value) => value
            .trim()
            .parse::<T>()
            .with_context(|| format!("failed to parse {name}={value:?}")),
        Err(env::VarError::NotPresent) => Ok(default),
        Err(error) => Err(error).with_context(|| format!("failed to read {name}")),
    }
}

fn env_bool(name: &str, default: bool) -> Result<bool> {
    match env::var(name) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => bail!("failed to parse {name}={value:?} as boolean"),
        },
        Err(env::VarError::NotPresent) => Ok(default),
        Err(error) => Err(error).with_context(|| format!("failed to read {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        JianServerPreference, default_jian_token_store_path, normalize_bark_url,
        validate_jian_credential, validate_public_base_url,
    };
    use std::path::PathBuf;

    #[test]
    fn normalizes_supported_bark_urls() -> anyhow::Result<()> {
        anyhow::ensure!(normalize_bark_url(" https://api.day.app/ ")? == "https://api.day.app");
        anyhow::ensure!(
            normalize_bark_url("https://BARK.EXAMPLE.COM")? == "https://bark.example.com"
        );
        anyhow::ensure!(
            normalize_bark_url("http://192.168.1.10:8080/")? == "http://192.168.1.10:8080"
        );
        anyhow::ensure!(normalize_bark_url("http://[::1]:8080/")? == "http://[::1]:8080");
        anyhow::ensure!(
            normalize_bark_url("https://example.com/bark///")? == "https://example.com/bark"
        );
        Ok(())
    }

    #[test]
    fn rejects_unsafe_or_unsupported_urls() {
        for value in [
            "https://api.day.app@evil.example",
            "https://api.day.app?target=localhost",
            "https://api.day.app/#fragment",
            "ftp://api.day.app",
            "not-a-url",
        ] {
            assert!(normalize_bark_url(value).is_err(), "accepted {value:?}");
        }
    }

    #[test]
    fn public_http_urls_accept_all_ip_loopback_forms_only() {
        assert!(validate_public_base_url("TEST_URL", "http://127.0.0.2:8080").is_ok());
        assert!(validate_public_base_url("TEST_URL", "http://[::1]:8080").is_ok());
        assert!(validate_public_base_url("TEST_URL", "http://localhost:8080").is_ok());
        assert!(validate_public_base_url("TEST_URL", "http://192.168.1.1:8080").is_err());
        assert!(validate_public_base_url("TEST_URL", "http://example.com").is_err());
    }

    #[test]
    fn parses_jian_server_preferences_and_validates_credentials() -> anyhow::Result<()> {
        anyhow::ensure!(JianServerPreference::parse("auto")? == JianServerPreference::Auto);
        anyhow::ensure!(
            JianServerPreference::parse("primary_first")? == JianServerPreference::PrimaryFirst
        );
        anyhow::ensure!(
            JianServerPreference::parse("backup")? == JianServerPreference::BackupFirst
        );
        anyhow::ensure!(JianServerPreference::parse("invalid").is_err());

        anyhow::ensure!(validate_jian_credential("JIAN_REFRESH_TOKEN", "rt_abc123", "rt_").is_ok());
        anyhow::ensure!(validate_jian_credential("JIAN_LOGIN_KEY", "lk_abc123", "lk_").is_ok());
        anyhow::ensure!(validate_jian_credential("JIAN_REFRESH_TOKEN", "at_wrong", "rt_").is_err());
        anyhow::ensure!(validate_jian_credential("JIAN_REFRESH_TOKEN", "rt_", "rt_").is_err());
        anyhow::ensure!(
            validate_jian_credential("JIAN_REFRESH_TOKEN", "rt_has space", "rt_").is_err()
        );
        anyhow::ensure!(
            default_jian_token_store_path("./data/disaster-alert.fjall")
                == PathBuf::from("./data/jian-project-token.json")
        );
        Ok(())
    }
}
