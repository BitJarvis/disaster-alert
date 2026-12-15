use crate::delivery::message::{
    AlertTiming, WeatherMatchDetail, format_disaster_alert,
    format_disaster_alert_with_weather_detail,
};
use crate::models::{
    AlertRule, DisasterEvent, MonitoringTarget, ProviderChannel, SourceSelection, Subscription,
    mask_device_key,
};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use url::Url;

const MAX_RESPONSE_BYTES: usize = 16 * 1024;
const MAX_TITLE_CHARS: usize = 180;
const MAX_SUBTITLE_CHARS: usize = 180;
const MAX_BODY_CHARS: usize = 4_000;
const MAX_BARK_PAYLOAD_BYTES: usize = 3_800;
/// Bark 单次常规推送的默认 HTTP 超时（涵盖自建节点同步转发至 Apple APNs 的往返耗时）
const DEFAULT_BARK_REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
/// 地震预警每秒倒计时更新的单次推送超时上限，避免单次卡顿堆积后续秒级刷新
const COUNTDOWN_REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
/// Bark HTTP 建连超时上限
const MAX_BARK_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) enum BarkDeliveryError {
    Transient(anyhow::Error),
    Permanent(anyhow::Error),
    /// Bark 服务端明确返回设备 Token 无效或未注册（HTTP 400 / 业务码 400），可供自动清理僵尸订阅使用
    InvalidDeviceToken(anyhow::Error),
}

impl BarkDeliveryError {
    pub(crate) const fn is_permanent(&self) -> bool {
        matches!(self, Self::Permanent(_) | Self::InvalidDeviceToken(_))
    }

    /// 判断是否为 Bark 明确指出的设备 Token 失效错误
    pub(crate) const fn is_invalid_device_token(&self) -> bool {
        matches!(self, Self::InvalidDeviceToken(_))
    }

    pub(crate) fn transient(error: impl Into<anyhow::Error>) -> Self {
        Self::Transient(error.into())
    }

    pub(crate) fn permanent(error: impl Into<anyhow::Error>) -> Self {
        Self::Permanent(error.into())
    }

    /// 构造明确的设备 Token 失效错误
    pub(crate) fn invalid_device_token(error: impl Into<anyhow::Error>) -> Self {
        Self::InvalidDeviceToken(error.into())
    }
}

impl std::fmt::Display for BarkDeliveryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transient(error) | Self::Permanent(error) | Self::InvalidDeviceToken(error) => {
                error.fmt(formatter)
            }
        }
    }
}

impl std::error::Error for BarkDeliveryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transient(error) | Self::Permanent(error) | Self::InvalidDeviceToken(error) => {
                error.source()
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BarkPushConfig {
    sound: Option<String>,
    volume: u8,
    group: String,
    call: bool,
    /// 可选 Bark 通知图标 HTTPS 地址（用于推送载荷的 `icon` 字段）
    icon_url: Option<String>,
    /// 单次 Bark 常规推送 HTTP 超时时间（范围 `1..=60` 秒）
    request_timeout: Duration,
}

#[derive(Debug, Clone)]
pub(crate) struct AlertRecipient<'a> {
    bark_url: &'a str,
    device_key: &'a str,
    target: &'a MonitoringTarget,
    /// 气象预警命中的完整行政区与真实距离补充展示信息
    weather_detail: Option<WeatherMatchDetail>,
}

#[derive(Clone)]
pub(crate) struct CountdownRecipient {
    bark_url: String,
    device_key: String,
    target: MonitoringTarget,
}

impl<'a> AlertRecipient<'a> {
    pub(crate) fn new(subscription: &'a Subscription, target: &'a MonitoringTarget) -> Self {
        Self {
            bark_url: subscription.bark_base_url(),
            device_key: subscription.device_key(),
            target,
            weather_detail: None,
        }
    }

    /// 附加气象预警完整行政区名称与真实距离信息
    pub(crate) fn with_weather_detail(
        mut self,
        weather_detail: Option<WeatherMatchDetail>,
    ) -> Self {
        self.weather_detail = weather_detail;
        self
    }

    pub(crate) fn to_countdown_recipient(&self) -> CountdownRecipient {
        CountdownRecipient {
            bark_url: self.bark_url.to_string(),
            device_key: self.device_key.to_string(),
            target: self.target.clone(),
        }
    }
}

struct BarkMessage<'a> {
    bark_url: &'a str,
    device_key: &'a str,
    level: &'a str,
    title: &'a str,
    subtitle: &'a str,
    body: &'a str,
    detail_url: Option<&'a str>,
    use_alert_sound: bool,
}

/// Bark 推送客户端，负责受限并发的可靠投递。
#[derive(Clone)]
pub(crate) struct BarkNotifier {
    allowed_urls: Arc<Vec<String>>,
    client: reqwest::Client,
    push_config: BarkPushConfig,
    concurrency: Arc<Semaphore>,
}

pub(crate) struct BarkPermit {
    _permit: OwnedSemaphorePermit,
}

impl BarkNotifier {
    pub(crate) fn new(
        allowed_urls: Vec<String>,
        pool_size: usize,
        max_concurrent: usize,
        push_config: BarkPushConfig,
    ) -> Result<Self> {
        push_config.validate()?;
        anyhow::ensure!(
            !allowed_urls.is_empty(),
            "Bark URL allowlist cannot be empty"
        );
        let request_timeout = push_config.request_timeout;
        let connect_timeout = request_timeout.min(MAX_BARK_CONNECT_TIMEOUT);
        let client = reqwest::Client::builder()
            .user_agent("DisasterAlert/1.0")
            .timeout(request_timeout)
            .connect_timeout(connect_timeout)
            .pool_max_idle_per_host(pool_size)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_keepalive(Duration::from_secs(60))
            .http2_adaptive_window(true)
            .http2_keep_alive_interval(Duration::from_secs(30))
            .http2_keep_alive_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;

        tracing::info!(
            event = "bark.initialized",
            allowed_url_count = allowed_urls.len(),
            pool_size,
            request_timeout_secs = request_timeout.as_secs(),
            "bark.initialized"
        );
        Ok(Self {
            allowed_urls: Arc::new(allowed_urls),
            client,
            push_config,
            concurrency: Arc::new(Semaphore::new(max_concurrent.max(1))),
        })
    }

    pub(crate) fn allows_bark_url(&self, bark_url: &str) -> bool {
        self.allowed_urls.iter().any(|allowed| allowed == bark_url)
    }

    pub(crate) fn allowed_bark_urls(&self) -> Vec<String> {
        self.allowed_urls.as_ref().clone()
    }

    pub(crate) async fn send_disaster_alert(
        &self,
        recipient: &AlertRecipient<'_>,
        level: &str,
        event: &DisasterEvent,
        timing: Option<&AlertTiming>,
        detail_url: &str,
    ) -> std::result::Result<(), BarkDeliveryError> {
        self.send_disaster_alert_inner(recipient, level, event, timing, Some(detail_url), true)
            .await
    }

    async fn send_disaster_alert_inner(
        &self,
        recipient: &AlertRecipient<'_>,
        level: &str,
        event: &DisasterEvent,
        timing: Option<&AlertTiming>,
        detail_url: Option<&str>,
        use_alert_sound: bool,
    ) -> std::result::Result<(), BarkDeliveryError> {
        let content = format_disaster_alert_with_weather_detail(
            event,
            recipient.target,
            timing,
            recipient.weather_detail.as_ref(),
            current_epoch_ms(),
        );
        let title = truncate_chars(&content.title, MAX_TITLE_CHARS);
        let subtitle = truncate_chars(&content.subtitle, MAX_SUBTITLE_CHARS);
        let body = truncate_chars(&content.body, MAX_BODY_CHARS);
        self.send_notification(BarkMessage {
            bark_url: recipient.bark_url,
            device_key: recipient.device_key,
            level,
            title: &title,
            subtitle: &subtitle,
            body: &body,
            detail_url,
            use_alert_sound,
        })
        .await
    }

    /// 按单条订阅规则向用户设备发送模拟测试通知（不落库、不生成详情页链接）
    pub(crate) async fn send_rule_test(
        &self,
        subscription: &Subscription,
    ) -> std::result::Result<(), BarkDeliveryError> {
        let alert = subscription
            .alerts
            .first()
            .context("test alert rule is missing")
            .map_err(BarkDeliveryError::permanent)?;
        let target = subscription
            .targets
            .first()
            .context("test alert target is missing")
            .map_err(BarkDeliveryError::permanent)?;
        let category = alert.category();
        let source = test_source(alert.sources());
        let now_ms = current_epoch_ms();
        let (title, description, magnitude, radius_km, level, timing) = match alert {
            AlertRule::EarthquakeWarning {
                estimated_intensity_bands,
                ..
            } => {
                let band = estimated_intensity_bands
                    .iter()
                    .max_by_key(|band| band.max)
                    .context("test alert intensity band is missing")
                    .map_err(BarkDeliveryError::permanent)?;
                (
                    "地震预警 模拟震源".to_string(),
                    format!("{} 规则测试", band.interruption_level.as_str()),
                    Some(6.2),
                    None,
                    band.interruption_level.as_str(),
                    Some(AlertTiming {
                        distance_km: 425.0,
                        hypocentral_km: 425.0,
                        estimated_intensity: f64::from(band.max),
                        p_arrival_at_ms: now_ms.saturating_add(53_000),
                        s_arrival_at_ms: now_ms.saturating_add(94_000),
                    }),
                )
            }
            AlertRule::EarthquakeReport {
                min_magnitude,
                scope,
                max_distance_km,
                ..
            } => (
                "地震速报 模拟震源".to_string(),
                format!(
                    "当前规则测试：最低震级 M{min_magnitude:.1}，范围 {}（附近 {max_distance_km:.0} km）",
                    scope.label()
                ),
                Some(*min_magnitude),
                None,
                "active",
                None,
            ),
            AlertRule::WeatherWarning {
                min_severity,
                fallback_radius_km,
                interruption_level,
                ..
            } => (
                "模拟气象预警".to_string(),
                format!(
                    "当前规则测试：{} 提醒，最低严重度 {min_severity}，坐标回退半径 {fallback_radius_km:.0} km",
                    interruption_level.as_str()
                ),
                None,
                None,
                interruption_level.as_str(),
                None,
            ),
            AlertRule::Tsunami { min_severity, .. } => (
                "模拟海啸预警".to_string(),
                format!("当前规则测试：最低严重度 {min_severity}"),
                None,
                None,
                rule_test_bark_level(*min_severity),
                None,
            ),
            AlertRule::Typhoon {
                max_center_distance_km,
                ..
            } => (
                "台风 模拟路径".to_string(),
                format!("当前规则测试：中心距离 {max_center_distance_km:.0} km 内"),
                None,
                Some(180.0),
                "active",
                None,
            ),
        };
        let regions = [
            target.region.province.trim(),
            target.region.city.trim(),
            target.region.district.trim(),
        ]
        .into_iter()
        .filter(|region| !region.is_empty())
        .map(ToOwned::to_owned)
        .collect();
        let event = DisasterEvent {
            category,
            channel: ProviderChannel::JianProject,
            source,
            event_id: "rule-test".to_string(),
            revision: "1".to_string(),
            report_num: 1,
            title,
            description,
            latitude: Some(target.point.latitude),
            longitude: Some(target.point.longitude),
            magnitude,
            depth_km: magnitude.map(|_| 10.0),
            affected_regions: regions,
            radius_km,
            level: 1,
            occurred_at: "当前规则测试".to_string(),
            final_report: false,
            cancel: false,
            training: true,
        };
        let recipient = AlertRecipient::new(subscription, target);
        self.send_disaster_alert_inner(&recipient, level, &event, timing.as_ref(), None, true)
            .await
    }

    pub(crate) async fn send_disaster_countdown(
        &self,
        recipient: &CountdownRecipient,
        event: &DisasterEvent,
        timing: &AlertTiming,
        detail_url: &str,
    ) -> std::result::Result<(), BarkDeliveryError> {
        let content =
            format_disaster_alert(event, &recipient.target, Some(timing), current_epoch_ms());
        let title = truncate_chars(&content.title, MAX_TITLE_CHARS);
        let subtitle = truncate_chars(&content.subtitle, MAX_SUBTITLE_CHARS);
        let body = truncate_chars(&content.body, MAX_BODY_CHARS);
        let countdown_timeout = COUNTDOWN_REQUEST_TIMEOUT.min(self.push_config.request_timeout);
        self.send_notification_with_options(
            BarkMessage {
                bark_url: &recipient.bark_url,
                device_key: &recipient.device_key,
                level: "passive",
                title: &title,
                subtitle: &subtitle,
                body: &body,
                detail_url: Some(detail_url),
                use_alert_sound: false,
            },
            None,
            Some(countdown_timeout),
        )
        .await
    }

    pub(crate) async fn acquire_permit(
        &self,
    ) -> std::result::Result<BarkPermit, BarkDeliveryError> {
        self.concurrency
            .clone()
            .acquire_owned()
            .await
            .map(|permit| BarkPermit { _permit: permit })
            .context("Bark delivery concurrency limiter closed")
            .map_err(BarkDeliveryError::transient)
    }

    pub(crate) fn try_acquire_permit(
        &self,
    ) -> std::result::Result<Option<BarkPermit>, BarkDeliveryError> {
        match self.concurrency.clone().try_acquire_owned() {
            Ok(permit) => Ok(Some(BarkPermit { _permit: permit })),
            Err(tokio::sync::TryAcquireError::NoPermits) => Ok(None),
            Err(error) => Err(BarkDeliveryError::transient(anyhow::anyhow!(
                "Bark delivery concurrency limiter closed: {error}"
            ))),
        }
    }

    pub(crate) async fn send_subscription_confirm_with_permit(
        &self,
        subscription: &Subscription,
        permit: BarkPermit,
    ) -> std::result::Result<(), BarkDeliveryError> {
        let title = "灾害预警接收测试";
        let (subtitle, body) = subscription_confirmation_summary(subscription);

        self.send_notification_with_permit(
            BarkMessage {
                bark_url: subscription.bark_base_url(),
                device_key: subscription.device_key(),
                level: "timeSensitive",
                title,
                subtitle: &subtitle,
                body: &body,
                detail_url: None,
                use_alert_sound: false,
            },
            Some(permit),
        )
        .await
    }

    async fn send_notification(
        &self,
        message: BarkMessage<'_>,
    ) -> std::result::Result<(), BarkDeliveryError> {
        self.send_notification_with_options(message, None, None)
            .await
    }

    async fn send_notification_with_permit(
        &self,
        message: BarkMessage<'_>,
        permit: Option<BarkPermit>,
    ) -> std::result::Result<(), BarkDeliveryError> {
        self.send_notification_with_options(message, permit, None)
            .await
    }

    async fn send_notification_with_options(
        &self,
        message: BarkMessage<'_>,
        permit: Option<BarkPermit>,
        timeout_override: Option<Duration>,
    ) -> std::result::Result<(), BarkDeliveryError> {
        let level = normalize_bark_level(message.level);
        let payload = fitted_bark_payload(&message, &self.push_config, level)
            .map_err(BarkDeliveryError::permanent)?;
        let BarkMessage {
            bark_url,
            device_key,
            level: _,
            title: _,
            subtitle: _,
            body: _,
            detail_url: _,
            use_alert_sound: _,
        } = message;
        if !self.allows_bark_url(bark_url) {
            return Err(BarkDeliveryError::permanent(anyhow::anyhow!(
                "订阅使用的 Bark URL 已被管理员停用，请重新配置"
            )));
        }
        let url = format!("{bark_url}/push");

        let _permit = match permit {
            Some(permit) => permit,
            None => self.acquire_permit().await?,
        };
        let mut request = self.client.post(&url).json(&payload);
        if let Some(timeout) = timeout_override {
            request = request.timeout(timeout);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                tracing::error!(
                    event = "bark.request_failed",
                    device_key = %mask_device_key(device_key),
                    error = ?error,
                    "bark.request_failed"
                );
                return Err(BarkDeliveryError::transient(error));
            }
        };
        let status = response.status();
        let status_code = status.as_u16();
        let body_text = limited_response_text(response).await.map_err(|error| {
            if status.is_success() || bark_failure_is_transient(status) {
                BarkDeliveryError::transient(error)
            } else {
                BarkDeliveryError::permanent(error)
            }
        })?;
        let outcome = classify_bark_response(status, &body_text);
        if outcome.is_ok() {
            tracing::debug!(
                event = "bark.push_succeeded",
                device_key = %mask_device_key(device_key),
                status = status_code,
                "bark.push_succeeded"
            );
            return Ok(());
        }
        if status.is_client_error() || status.is_success() {
            tracing::warn!(
                event = "bark.push_rejected",
                device_key = %mask_device_key(device_key),
                status = status_code,
                cleanup = false,
                "bark.push_rejected"
            );
        } else {
            tracing::error!(
                event = "bark.push_failed",
                device_key = %mask_device_key(device_key),
                status = status_code,
                "bark.push_failed"
            );
        }
        outcome
    }
}

fn bark_failure_is_transient(status: reqwest::StatusCode) -> bool {
    status.is_server_error()
        || status == reqwest::StatusCode::REQUEST_TIMEOUT
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
}

fn current_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn subscription_confirmation_summary(subscription: &Subscription) -> (String, String) {
    let target_names = subscription
        .targets
        .iter()
        .map(|target| {
            let name = target.label.trim();
            if name.is_empty() {
                "未命名地点"
            } else {
                name
            }
        })
        .collect::<Vec<_>>();
    let category_names = subscription
        .alerts
        .iter()
        .map(|alert| alert.category().label())
        .collect::<Vec<_>>();
    let subtitle = format!(
        "Bark 通知通道正常 · {} 个地点 · {} 类预警",
        target_names.len(),
        category_names.len()
    );
    let body = format!(
        "监测地点：{}\n预警类型：{}\n请返回网页查看订阅保存结果。",
        target_names.join("、"),
        category_names.join("、")
    );
    (subtitle, body)
}

fn normalize_bark_level(level: &str) -> &'static str {
    match level.trim().to_ascii_lowercase().as_str() {
        "passive" => "passive",
        "active" => "active",
        "timesensitive" => "timeSensitive",
        "critical" => "critical",
        _ => "critical",
    }
}

fn bark_payload(
    message: &BarkMessage<'_>,
    push_config: &BarkPushConfig,
    level: &str,
) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "device_key": message.device_key,
        "title": message.title,
        "subtitle": message.subtitle,
        "body": message.body,
        "group": push_config.group,
        "level": level,
    });
    if let Some(detail_url) = message.detail_url {
        payload["url"] = serde_json::json!(detail_url);
    }
    if level != "passive" && message.use_alert_sound {
        payload["volume"] = serde_json::json!(push_config.volume);
        if push_config.call {
            payload["call"] = serde_json::json!("1");
        }
        if let Some(sound) = &push_config.sound {
            payload["sound"] = serde_json::json!(sound);
        }
    }
    if let Some(icon_url) = &push_config.icon_url {
        payload["icon"] = serde_json::json!(icon_url);
    }
    payload
}

fn test_source(sources: &SourceSelection) -> String {
    match sources {
        SourceSelection::All => "rule-test.all-sources".to_string(),
        SourceSelection::Include { ids } => ids
            .first()
            .cloned()
            .unwrap_or_else(|| "rule-test.selected-source".to_string()),
    }
}

fn rule_test_bark_level(severity: u8) -> &'static str {
    if severity >= 3 {
        "critical"
    } else if severity >= 2 {
        "active"
    } else {
        "passive"
    }
}

fn fitted_bark_payload(
    message: &BarkMessage<'_>,
    push_config: &BarkPushConfig,
    level: &str,
) -> Result<serde_json::Value> {
    let mut payload = bark_payload(message, push_config, level);
    if serde_json::to_vec(&payload)?.len() <= MAX_BARK_PAYLOAD_BYTES {
        return Ok(payload);
    }

    for (field, value) in [
        ("body", message.body),
        ("subtitle", message.subtitle),
        ("title", message.title),
    ] {
        fit_payload_field(&mut payload, field, value)?;
        if serde_json::to_vec(&payload)?.len() <= MAX_BARK_PAYLOAD_BYTES {
            return Ok(payload);
        }
    }
    anyhow::bail!("Bark detail URL leaves no room for a valid push payload")
}

fn fit_payload_field(payload: &mut serde_json::Value, field: &str, value: &str) -> Result<()> {
    let mut low = 0usize;
    let mut high = value.len();
    let mut best = None;
    while low <= high {
        let middle = low + (high - low) / 2;
        let body = truncate_utf8_bytes_with_ellipsis(value, middle);
        payload[field] = serde_json::json!(body);
        if serde_json::to_vec(&payload)?.len() <= MAX_BARK_PAYLOAD_BYTES {
            best = Some(payload[field].clone());
            low = middle.saturating_add(1);
        } else if middle == 0 {
            break;
        } else {
            high = middle - 1;
        }
    }
    payload[field] = best.unwrap_or_else(|| serde_json::json!(""));
    Ok(())
}

fn truncate_utf8_bytes_with_ellipsis(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let ellipsis = "…";
    if max_bytes < ellipsis.len() {
        return String::new();
    }
    let mut end = (max_bytes - ellipsis.len()).min(value.len());
    while !value.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    let mut output = String::with_capacity(end + ellipsis.len());
    output.push_str(&value[..end]);
    output.push_str(ellipsis);
    output
}

impl BarkPushConfig {
    #[must_use]
    pub(crate) fn new(sound: Option<String>, volume: u8, group: String, call: bool) -> Self {
        Self {
            sound,
            volume,
            group,
            call,
            icon_url: None,
            request_timeout: DEFAULT_BARK_REQUEST_TIMEOUT,
        }
    }

    /// 配置可选的 Bark 通知自定义图标地址（白底 `/img/icon.png` 等）
    #[must_use]
    pub(crate) fn with_icon_url(mut self, icon_url: Option<String>) -> Self {
        self.icon_url = icon_url;
        self
    }

    /// 配置常规 Bark 推送的单次 HTTP 请求超时时间
    #[must_use]
    pub(crate) fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    fn validate(&self) -> Result<()> {
        anyhow::ensure!(self.volume <= 10, "BARK_VOLUME must be in 0..=10");
        anyhow::ensure!(
            self.request_timeout >= Duration::from_secs(1)
                && self.request_timeout <= Duration::from_secs(60),
            "BARK_TIMEOUT_SECONDS must be in 1..=60"
        );
        if let Some(icon_url) = &self.icon_url {
            let parsed = Url::parse(icon_url).context("invalid BARK_ICON_URL")?;
            anyhow::ensure!(
                matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
                "BARK_ICON_URL must be an absolute HTTP(S) URL"
            );
        }
        Ok(())
    }
}

fn classify_bark_response(
    status: reqwest::StatusCode,
    body: &str,
) -> std::result::Result<(), BarkDeliveryError> {
    if !status.is_success() {
        let detail = bark_response_detail(body);
        let error = anyhow::anyhow!("Bark push failed: HTTP {}{detail}", status.as_u16());
        return if bark_failure_is_transient(status) {
            Err(BarkDeliveryError::transient(error))
        } else if status == reqwest::StatusCode::BAD_REQUEST
            && is_invalid_device_token_message(&detail)
        {
            Err(BarkDeliveryError::invalid_device_token(error))
        } else {
            Err(BarkDeliveryError::permanent(error))
        };
    }
    if body.trim().is_empty() {
        return Ok(());
    }

    #[derive(Deserialize)]
    struct BarkEnvelope {
        code: Option<i64>,
        success: Option<bool>,
        message: Option<String>,
    }

    let response = serde_json::from_str::<BarkEnvelope>(body).map_err(|error| {
        BarkDeliveryError::transient(
            anyhow::Error::new(error).context("Bark push returned an invalid application response"),
        )
    })?;
    let detail = response
        .message
        .as_deref()
        .map(sanitize_provider_message)
        .filter(|message| !message.is_empty())
        .map_or_else(String::new, |message| format!(": {message}"));
    match response.code {
        Some(200) if response.success != Some(false) => Ok(()),
        None if response.success == Some(true) => Ok(()),
        Some(429) => Err(BarkDeliveryError::transient(anyhow::anyhow!(
            "Bark push failed: application code 429{detail}"
        ))),
        Some(code) if (500..=599).contains(&code) => Err(BarkDeliveryError::transient(
            anyhow::anyhow!("Bark push failed: application code {code}{detail}"),
        )),
        Some(400) if is_invalid_device_token_message(&detail) => {
            Err(BarkDeliveryError::invalid_device_token(anyhow::anyhow!(
                "Bark push failed: application code 400{detail}"
            )))
        }
        Some(code) if (400..=499).contains(&code) => Err(BarkDeliveryError::permanent(
            anyhow::anyhow!("Bark push failed: application code {code}{detail}"),
        )),
        Some(code) => Err(BarkDeliveryError::transient(anyhow::anyhow!(
            "Bark push returned contradictory fields: code {code}, success {:?}{detail}",
            response.success
        ))),
        None if response.success == Some(false) => Err(BarkDeliveryError::permanent(
            anyhow::anyhow!("Bark push was rejected{detail}"),
        )),
        None => Err(BarkDeliveryError::transient(anyhow::anyhow!(
            "Bark push response omitted both code and success"
        ))),
    }
}

/// 严格判断 Bark 错误消息是否明确表示目标设备的推送 Token 已失效或未注册，
/// 避免把普通参数错误、鉴权异常或限流误判为设备失效
fn is_invalid_device_token_message(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("device token invalid")
        || lower.contains("failed to get device token")
        || lower.contains("baddevicetoken")
        || lower.contains("unregistered")
}

fn bark_response_detail(body: &str) -> String {
    #[derive(Deserialize)]
    struct ErrorEnvelope {
        code: Option<i64>,
        message: Option<String>,
    }
    let Ok(response) = serde_json::from_str::<ErrorEnvelope>(body) else {
        return String::new();
    };
    let mut parts = Vec::with_capacity(2);
    if let Some(code) = response.code {
        parts.push(format!("application code {code}"));
    }
    if let Some(message) = response.message {
        let message = sanitize_provider_message(&message);
        if !message.is_empty() {
            parts.push(message);
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(": "))
    }
}

fn sanitize_provider_message(message: &str) -> String {
    message
        .chars()
        .filter(|character| !character.is_control())
        .take(256)
        .collect::<String>()
        .trim()
        .to_string()
}

async fn limited_response_text(mut response: reqwest::Response) -> Result<String> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        anyhow::bail!("Bark response exceeded size limit");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("failed to read Bark response")?
    {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            anyhow::bail!("Bark response exceeded size limit");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    value
        .chars()
        .take(max_chars.saturating_sub(1))
        .chain(['…'])
        .collect()
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    use super::{
        AlertRecipient, AlertTiming, BarkMessage, BarkNotifier, BarkPushConfig,
        DEFAULT_BARK_REQUEST_TIMEOUT, MAX_BARK_PAYLOAD_BYTES, bark_failure_is_transient,
        bark_payload, classify_bark_response, current_epoch_ms, fitted_bark_payload,
        normalize_bark_level, subscription_confirmation_summary, truncate_chars,
        truncate_utf8_bytes_with_ellipsis,
    };
    use crate::models::{
        AdministrativeRegion, AlertRule, DisasterCategory, DisasterEvent, GeoPoint,
        InterruptionLevel, MonitoringTarget, NotificationDestination, ProviderChannel,
        SourceSelection, Subscription,
    };
    use std::time::Duration;

    #[test]
    fn truncation_preserves_utf8_boundaries() {
        let truncated = truncate_chars("灾害预警abcdef", 6);
        assert_eq!(truncated, "灾害预警a…");
        assert_eq!(truncated.chars().count(), 6);

        assert_eq!(truncate_utf8_bytes_with_ellipsis("灾害abcdef", 8), "灾…");
        assert_eq!(truncate_utf8_bytes_with_ellipsis("灾害abcdef", 0), "");
        assert_eq!(truncate_utf8_bytes_with_ellipsis("灾害abcdef", 1), "");
        assert_eq!(truncate_utf8_bytes_with_ellipsis("灾害abcdef", 2), "");
    }

    #[test]
    fn only_retryable_http_statuses_are_classified_as_transient() {
        assert!(bark_failure_is_transient(
            reqwest::StatusCode::REQUEST_TIMEOUT
        ));
        assert!(bark_failure_is_transient(
            reqwest::StatusCode::TOO_MANY_REQUESTS
        ));
        assert!(bark_failure_is_transient(reqwest::StatusCode::BAD_GATEWAY));
        assert!(!bark_failure_is_transient(reqwest::StatusCode::BAD_REQUEST));
        assert!(!bark_failure_is_transient(
            reqwest::StatusCode::UNAUTHORIZED
        ));
        assert!(!bark_failure_is_transient(reqwest::StatusCode::OK));
    }

    #[test]
    fn application_status_controls_delivery_outcome() {
        assert!(classify_bark_response(reqwest::StatusCode::OK, r#"{"code":200}"#).is_ok());
        assert!(matches!(
            classify_bark_response(reqwest::StatusCode::OK, r#"{"code":503,"message":"busy"}"#),
            Err(super::BarkDeliveryError::Transient(_))
        ));
        assert!(matches!(
            classify_bark_response(
                reqwest::StatusCode::OK,
                r#"{"code":400,"success":true,"message":"bad key"}"#
            ),
            Err(super::BarkDeliveryError::Permanent(_))
        ));
        assert!(
            classify_bark_response(reqwest::StatusCode::OK, r#"{"code":200,"success":false}"#)
                .is_err()
        );
    }

    #[test]
    fn subscription_confirmation_is_clear_without_coordinates() {
        let subscription = Subscription::new(
            NotificationDestination::Bark {
                base_url: "https://api.day.app".to_string(),
                device_key: "abc123".to_string(),
            },
            vec![MonitoringTarget {
                label: "东京".to_string(),
                point: GeoPoint {
                    latitude: 35.6,
                    longitude: 139.6,
                },
                region: crate::models::AdministrativeRegion::default(),
            }],
            vec![AlertRule::default_for(DisasterCategory::EarthquakeWarning)],
        );

        let (subtitle, body) = subscription_confirmation_summary(&subscription);

        assert_eq!(subtitle, "Bark 通知通道正常 · 1 个地点 · 1 类预警");
        assert!(body.contains("监测地点：东京"));
        assert!(body.contains("预警类型：地震预警"));
        assert!(!body.contains("35.6"));
        assert!(!body.contains("139.6"));
    }

    #[test]
    fn subscription_confirmation_requests_a_banner_without_repeated_ringing() {
        let message = BarkMessage {
            bark_url: "https://api.day.app",
            device_key: "abc123",
            level: "timeSensitive",
            title: "灾害预警接收测试",
            subtitle: "接收测试成功",
            body: "订阅配置正在保存",
            detail_url: None,
            use_alert_sound: false,
        };
        let config = BarkPushConfig {
            sound: Some("alarm".to_string()),
            volume: 10,
            group: "灾害预警".to_string(),
            call: true,
            icon_url: None,
            request_timeout: DEFAULT_BARK_REQUEST_TIMEOUT,
        };
        let level = normalize_bark_level(message.level);

        let payload = bark_payload(&message, &config, level);

        assert_eq!(payload["level"], "timeSensitive");
        assert!(payload.get("sound").is_none());
        assert!(payload.get("volume").is_none());
        assert!(payload.get("call").is_none());
    }

    #[test]
    fn disaster_alerts_keep_the_configured_alert_sound() {
        let message = BarkMessage {
            bark_url: "https://api.day.app",
            device_key: "abc123",
            level: "critical",
            title: "地震预警",
            subtitle: "接收测试",
            body: "测试内容",
            detail_url: Some("https://alert.example.com/incidents/test"),
            use_alert_sound: true,
        };
        let config = BarkPushConfig {
            sound: Some("alarm".to_string()),
            volume: 10,
            group: "灾害预警".to_string(),
            call: true,
            icon_url: Some("https://alerts.example.com/img/icon.png".to_string()),
            request_timeout: DEFAULT_BARK_REQUEST_TIMEOUT,
        };

        let payload = bark_payload(&message, &config, normalize_bark_level(message.level));

        assert_eq!(payload["level"], "critical");
        assert_eq!(payload["sound"], "alarm");
        assert_eq!(payload["volume"], 10);
        assert_eq!(payload["call"], "1");
        assert_eq!(payload["url"], "https://alert.example.com/incidents/test");
        assert_eq!(payload["icon"], "https://alerts.example.com/img/icon.png");
    }

    #[tokio::test]
    async fn countdown_pushes_do_not_repeat_the_alert_sound() -> anyhow::Result<()> {
        async fn capture(
            axum::extract::State(sender): axum::extract::State<
                tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
            >,
            axum::Json(payload): axum::Json<serde_json::Value>,
        ) -> axum::Json<serde_json::Value> {
            let _sent = sender.send(payload);
            axum::Json(serde_json::json!({ "code": 200 }))
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let app = axum::Router::new()
            .route("/push", axum::routing::post(capture))
            .with_state(sender);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let base_url = format!("http://{address}");
        let subscription = Subscription::new(
            NotificationDestination::Bark {
                base_url: base_url.clone(),
                device_key: "abc123".to_string(),
            },
            vec![MonitoringTarget {
                label: "上海家中".to_string(),
                point: GeoPoint {
                    latitude: 31.2,
                    longitude: 121.5,
                },
                region: crate::models::AdministrativeRegion::default(),
            }],
            vec![AlertRule::default_for(DisasterCategory::EarthquakeWarning)],
        );
        let event = DisasterEvent {
            category: DisasterCategory::EarthquakeWarning,
            channel: ProviderChannel::FanStudio,
            source: "fanstudio.eew".to_string(),
            event_id: "event".to_string(),
            revision: "1".to_string(),
            report_num: 1,
            title: "地震预警 四川泸定".to_string(),
            description: String::new(),
            latitude: Some(29.6),
            longitude: Some(102.1),
            magnitude: Some(6.2),
            depth_km: Some(10.0),
            affected_regions: Vec::new(),
            radius_km: None,
            level: 3,
            occurred_at: "2026-07-14T10:20:30+08:00".to_string(),
            final_report: false,
            cancel: false,
            training: false,
        };
        let now_ms = current_epoch_ms();
        let timing = AlertTiming {
            distance_km: 82.0,
            hypocentral_km: 83.0,
            estimated_intensity: 3.2,
            p_arrival_at_ms: now_ms.saturating_add(2_000),
            s_arrival_at_ms: now_ms.saturating_add(5_000),
        };
        let notifier = BarkNotifier::new(
            vec![base_url],
            2,
            2,
            BarkPushConfig::new(Some("alarm".to_string()), 10, "灾害预警".to_string(), true),
        )?;
        let recipient = AlertRecipient::new(&subscription, &subscription.targets[0]);
        notifier
            .send_disaster_alert(
                &recipient,
                "critical",
                &event,
                Some(&timing),
                "https://alerts.example.test/detail",
            )
            .await?;
        notifier
            .send_disaster_countdown(
                &recipient.to_countdown_recipient(),
                &event,
                &timing,
                "https://alerts.example.test/detail",
            )
            .await?;

        let initial = receiver
            .recv()
            .await
            .context("missing initial Bark payload")?;
        let countdown = receiver
            .recv()
            .await
            .context("missing countdown Bark payload")?;
        anyhow::ensure!(
            initial["title"]
                .as_str()
                .is_some_and(|title| title.starts_with("地震播报 ") && title.ends_with("秒后到达"))
        );
        anyhow::ensure!(initial["sound"] == "alarm");
        anyhow::ensure!(initial["volume"] == 10);
        anyhow::ensure!(initial["call"] == "1");
        anyhow::ensure!(countdown.get("sound").is_none());
        anyhow::ensure!(countdown.get("volume").is_none());
        anyhow::ensure!(countdown.get("call").is_none());
        anyhow::ensure!(countdown["level"] == "passive");
        server.abort();
        Ok(())
    }

    #[test]
    fn long_signed_detail_url_is_preserved_by_truncating_display_fields() -> anyhow::Result<()> {
        let detail_url = format!(
            "https://alert.example.com/incidents/{}/notifications/{}",
            "a".repeat(22),
            "b".repeat(2_850)
        );
        let title = "标题".repeat(180);
        let subtitle = "副标题".repeat(180);
        let body = "内容".repeat(4_000);
        let message = BarkMessage {
            bark_url: "https://api.day.app",
            device_key: "abc123",
            level: "critical",
            title: &title,
            subtitle: &subtitle,
            body: &body,
            detail_url: Some(&detail_url),
            use_alert_sound: true,
        };
        let config = BarkPushConfig {
            sound: Some("alarm".to_string()),
            volume: 10,
            group: "灾害预警".repeat(20),
            call: true,
            icon_url: None,
            request_timeout: DEFAULT_BARK_REQUEST_TIMEOUT,
        };

        let payload = fitted_bark_payload(&message, &config, "critical")?;

        anyhow::ensure!(payload["url"] == detail_url);
        anyhow::ensure!(serde_json::to_vec(&payload)?.len() <= MAX_BARK_PAYLOAD_BYTES);
        anyhow::ensure!(
            payload["body"]
                .as_str()
                .is_some_and(|value| value.len() < body.len())
        );
        Ok(())
    }

    #[test]
    fn bark_push_config_attaches_validated_icon_url() -> anyhow::Result<()> {
        let config =
            BarkPushConfig::new(Some("alarm".to_string()), 10, "灾害预警".to_string(), true)
                .with_icon_url(Some("https://alert.example.com/img/icon.png".to_string()));
        config.validate()?;
        let message = BarkMessage {
            bark_url: "https://api.day.app",
            device_key: "abc123",
            level: "active",
            title: "测试标题",
            subtitle: "测试副标题",
            body: "测试正文",
            detail_url: None,
            use_alert_sound: true,
        };
        let payload = bark_payload(&message, &config, "active");
        anyhow::ensure!(payload["icon"] == "https://alert.example.com/img/icon.png");

        let invalid = BarkPushConfig::new(None, 10, "灾害预警".to_string(), true)
            .with_icon_url(Some("ftp://example.com/icon.png".to_string()));
        anyhow::ensure!(invalid.validate().is_err());

        let valid_timeout = BarkPushConfig::new(None, 10, "灾害预警".to_string(), true)
            .with_request_timeout(Duration::from_secs(12));
        valid_timeout.validate()?;
        let zero_timeout = BarkPushConfig::new(None, 10, "灾害预警".to_string(), true)
            .with_request_timeout(Duration::from_secs(0));
        anyhow::ensure!(zero_timeout.validate().is_err());
        let excessive_timeout = BarkPushConfig::new(None, 10, "灾害预警".to_string(), true)
            .with_request_timeout(Duration::from_secs(61));
        anyhow::ensure!(excessive_timeout.validate().is_err());
        Ok(())
    }

    #[test]
    fn classifies_explicit_invalid_device_token_errors_strictly() {
        let invalid_token = classify_bark_response(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"code":400,"message":"failed to get device token: device token invalid"}"#,
        );
        assert!(
            invalid_token
                .as_ref()
                .is_err_and(|error| { error.is_permanent() && error.is_invalid_device_token() })
        );

        let missing_token = classify_bark_response(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"code":400,"message":"failed to get device token: failed to get [abc] device token from database"}"#,
        );
        assert!(
            missing_token
                .as_ref()
                .is_err_and(|error| error.is_invalid_device_token())
        );

        let app_400_apns = classify_bark_response(
            reqwest::StatusCode::OK,
            r#"{"code":400,"message":"BadDeviceToken"}"#,
        );
        assert!(
            app_400_apns
                .as_ref()
                .is_err_and(|error| error.is_invalid_device_token())
        );

        let generic_400 = classify_bark_response(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"code":400,"message":"invalid request body"}"#,
        );
        assert!(
            generic_400
                .as_ref()
                .is_err_and(|error| { error.is_permanent() && !error.is_invalid_device_token() })
        );

        let not_found = classify_bark_response(
            reqwest::StatusCode::NOT_FOUND,
            r#"{"code":404,"message":"device token invalid"}"#,
        );
        assert!(
            not_found
                .as_ref()
                .is_err_and(|error| { error.is_permanent() && !error.is_invalid_device_token() })
        );
    }

    #[tokio::test]
    async fn weather_warning_respects_passive_default_and_user_higher_levels() -> anyhow::Result<()>
    {
        async fn capture(
            axum::extract::State(sender): axum::extract::State<
                tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
            >,
            axum::Json(payload): axum::Json<serde_json::Value>,
        ) -> axum::Json<serde_json::Value> {
            let _sent = sender.send(payload);
            axum::Json(serde_json::json!({ "code": 200 }))
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let app = axum::Router::new()
            .route("/push", axum::routing::post(capture))
            .with_state(sender);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let base_url = format!("http://{address}");
        let passive_subscription = Subscription::new(
            NotificationDestination::Bark {
                base_url: base_url.clone(),
                device_key: "abc123".to_string(),
            },
            vec![MonitoringTarget {
                label: "上海家中".to_string(),
                point: GeoPoint {
                    latitude: 31.2,
                    longitude: 121.5,
                },
                region: AdministrativeRegion {
                    province: "上海市".to_string(),
                    city: "上海市".to_string(),
                    district: String::new(),
                },
            }],
            vec![AlertRule::WeatherWarning {
                sources: SourceSelection::All,
                min_severity: 4,
                fallback_radius_km: 100.0,
                interruption_level: InterruptionLevel::Passive,
            }],
        );
        let critical_subscription = Subscription::new(
            NotificationDestination::Bark {
                base_url: base_url.clone(),
                device_key: "def456".to_string(),
            },
            passive_subscription.targets.clone(),
            vec![AlertRule::WeatherWarning {
                sources: SourceSelection::All,
                min_severity: 4,
                fallback_radius_km: 100.0,
                interruption_level: InterruptionLevel::Critical,
            }],
        );
        let red_weather_event = DisasterEvent {
            category: DisasterCategory::WeatherWarning,
            channel: ProviderChannel::JianProject,
            source: "jian.weather".to_string(),
            event_id: "weather-red-1".to_string(),
            revision: "1".to_string(),
            report_num: 1,
            title: "上海市气象台发布暴雨红色预警".to_string(),
            description: "强降雨持续".to_string(),
            latitude: Some(31.2),
            longitude: Some(121.5),
            magnitude: None,
            depth_km: None,
            affected_regions: vec!["上海市".to_string()],
            radius_km: None,
            level: 4,
            occurred_at: "2026-12-15T02:00:00Z".to_string(),
            final_report: false,
            cancel: false,
            training: false,
        };
        let notifier = BarkNotifier::new(
            vec![base_url],
            2,
            2,
            BarkPushConfig::new(Some("alarm".to_string()), 10, "灾害预警".to_string(), true),
        )?;
        let passive_recipient =
            AlertRecipient::new(&passive_subscription, &passive_subscription.targets[0]);
        let critical_recipient =
            AlertRecipient::new(&critical_subscription, &critical_subscription.targets[0]);

        notifier
            .send_disaster_alert(
                &passive_recipient,
                "passive",
                &red_weather_event,
                None,
                "https://alerts.example.test/detail",
            )
            .await?;
        notifier.send_rule_test(&passive_subscription).await?;

        for label in ["passive weather warning", "passive weather rule test"] {
            let payload = receiver
                .recv()
                .await
                .with_context(|| format!("missing Bark payload for {label}"))?;
            anyhow::ensure!(payload["level"] == "passive");
            anyhow::ensure!(payload.get("sound").is_none());
            anyhow::ensure!(payload.get("volume").is_none());
            anyhow::ensure!(payload.get("call").is_none());
        }

        notifier
            .send_disaster_alert(
                &critical_recipient,
                "critical",
                &red_weather_event,
                None,
                "https://alerts.example.test/detail",
            )
            .await?;
        notifier.send_rule_test(&critical_subscription).await?;

        for label in ["critical weather warning", "critical weather rule test"] {
            let payload = receiver
                .recv()
                .await
                .with_context(|| format!("missing Bark payload for {label}"))?;
            anyhow::ensure!(payload["level"] == "critical");
            anyhow::ensure!(payload["sound"] == "alarm");
            anyhow::ensure!(payload["volume"] == 10);
            anyhow::ensure!(payload["call"] == "1");
        }
        server.abort();
        Ok(())
    }
}
