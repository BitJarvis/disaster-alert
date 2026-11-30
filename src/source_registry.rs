use crate::models::{AlertRule, DisasterCategory, ProviderChannel};
use serde::Serialize;

/// 单个上游灾害数据源的注册定义
#[derive(Debug, Clone, Copy)]
pub(crate) struct SourceDefinition {
    /// 全局唯一来源 ID（如 `jian.cenc`、`wolfx.cenc_eew`）
    pub(crate) id: &'static str,
    /// 对应上游协议内的原始源键（如 `cenc`、`jma-eew`）
    pub(crate) provider_key: &'static str,
    /// 所属上游数据渠道
    pub(crate) channel: ProviderChannel,
    /// 所属灾种分类
    pub(crate) category: DisasterCategory,
    /// 前端展示分组 ID
    pub(crate) group_id: &'static str,
    /// 前端展示分组名称
    pub(crate) group_label: &'static str,
    /// 前端展示来源名称
    pub(crate) label: &'static str,
    /// 当事件时间不含显式时区偏移时使用的默认 UTC 偏移秒数（`None` 表示必须自带时区）
    pub(crate) default_utc_offset_seconds: Option<i64>,
    /// 是否为已停运历史来源（保留以校验与兼容存量订阅，但不在前端选项中暴露）
    pub(crate) legacy: bool,
}

/// 前端订阅界面使用的来源分组
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SourceGroup {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    pub(crate) sources: Vec<SourceOption>,
}

/// 前端订阅界面使用的灾种配置选项
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CategoryOption {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    pub(crate) source_groups: Vec<SourceGroup>,
    pub(crate) default_alert: AlertRule,
}

/// 前端订阅界面展示的单个来源选项
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct SourceOption {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
}

/// 查询指定来源在未提供显式时区偏移时的默认 UTC 偏移秒数
pub(crate) fn default_utc_offset_seconds(source: &str) -> Option<i64> {
    find(source).and_then(|definition| definition.default_utc_offset_seconds)
}

macro_rules! source {
    ($id:literal, $key:literal, $channel:ident, $category:ident, $group:literal, $group_label:literal, $label:literal, $offset:expr) => {
        SourceDefinition {
            id: $id,
            provider_key: $key,
            channel: ProviderChannel::$channel,
            category: DisasterCategory::$category,
            group_id: $group,
            group_label: $group_label,
            label: $label,
            default_utc_offset_seconds: $offset,
            legacy: false,
        }
    };
    (legacy $id:literal, $key:literal, $channel:ident, $category:ident, $group:literal, $group_label:literal, $label:literal, $offset:expr) => {
        SourceDefinition {
            id: $id,
            provider_key: $key,
            channel: ProviderChannel::$channel,
            category: DisasterCategory::$category,
            group_id: $group,
            group_label: $group_label,
            label: $label,
            default_utc_offset_seconds: $offset,
            legacy: true,
        }
    };
}

/// 全部受支持的上游灾害数据源注册表（前端选项仅展示非 legacy 活跃来源）
pub(crate) const SOURCES: &[SourceDefinition] = &[
    // --- Wolfx 地震预警 ---
    source!(
        "wolfx.jma_eew",
        "jma_eew",
        Wolfx,
        EarthquakeWarning,
        "wolfx-earthquake-warning",
        "Wolfx 地震预警",
        "Wolfx 日本气象厅",
        Some(9 * 3600)
    ),
    source!(
        "wolfx.sc_eew",
        "sc_eew",
        Wolfx,
        EarthquakeWarning,
        "wolfx-earthquake-warning",
        "Wolfx 地震预警",
        "Wolfx 四川地震局",
        Some(8 * 3600)
    ),
    source!(
        "wolfx.cenc_eew",
        "cenc_eew",
        Wolfx,
        EarthquakeWarning,
        "wolfx-earthquake-warning",
        "Wolfx 地震预警",
        "Wolfx 中国地震台网",
        Some(8 * 3600)
    ),
    source!(
        "wolfx.fj_eew",
        "fj_eew",
        Wolfx,
        EarthquakeWarning,
        "wolfx-earthquake-warning",
        "Wolfx 地震预警",
        "Wolfx 福建地震局",
        Some(8 * 3600)
    ),
    source!(
        "wolfx.cq_eew",
        "cq_eew",
        Wolfx,
        EarthquakeWarning,
        "wolfx-earthquake-warning",
        "Wolfx 地震预警",
        "Wolfx 重庆地震局",
        Some(8 * 3600)
    ),
    // --- Huania 地震预警 ---
    source!(
        "huania.earlywarning",
        "earlywarning",
        Huania,
        EarthquakeWarning,
        "huania-earthquake-warning",
        "Huania 地震预警",
        "Huania 地震预警",
        None
    ),
    // --- Jian Project 地震预警 ---
    // Jian Project 协议解析器会将所有数值时间戳统一格式化为 UTC+8，
    // 对自带显式偏移（如 JMA +09:00）的字符串则保留原偏移由解析器优先采用。
    source!(
        "jian.cea",
        "cea",
        JianProject,
        EarthquakeWarning,
        "jian-earthquake-warning",
        "Jian Project 地震预警",
        "中国地震预警网",
        Some(8 * 3600)
    ),
    source!(
        "jian.cea-pr",
        "cea-pr",
        JianProject,
        EarthquakeWarning,
        "jian-earthquake-warning",
        "Jian Project 地震预警",
        "中国地震预警网省级分中心",
        Some(8 * 3600)
    ),
    source!(
        "jian.cwa-eew",
        "cwa-eew",
        JianProject,
        EarthquakeWarning,
        "jian-earthquake-warning",
        "Jian Project 地震预警",
        "台湾中央气象署预警",
        Some(8 * 3600)
    ),
    source!(
        "jian.jma-eew",
        "jma-eew",
        JianProject,
        EarthquakeWarning,
        "jian-earthquake-warning",
        "Jian Project 地震预警",
        "日本气象厅紧急地震速报",
        Some(8 * 3600)
    ),
    source!(
        "jian.sa",
        "sa",
        JianProject,
        EarthquakeWarning,
        "jian-earthquake-warning",
        "Jian Project 地震预警",
        "ShakeAlert",
        Some(8 * 3600)
    ),
    source!(
        "jian.kma-eew",
        "kma-eew",
        JianProject,
        EarthquakeWarning,
        "jian-earthquake-warning",
        "Jian Project 地震预警",
        "韩国气象厅预警",
        Some(8 * 3600)
    ),
    source!(
        "jian.early-est",
        "early-est",
        JianProject,
        EarthquakeWarning,
        "jian-earthquake-warning",
        "Jian Project 地震预警",
        "INGV Early-est 快速定位",
        Some(8 * 3600)
    ),
    // --- Jian Project 地震速报 ---
    source!(
        "jian.cenc",
        "cenc",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "中国地震台网测定",
        Some(8 * 3600)
    ),
    source!(
        "jian.yunnan",
        "yunnan",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "云南省地震局",
        Some(8 * 3600)
    ),
    source!(
        "jian.shanxi",
        "shanxi",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "山西省地震局",
        Some(8 * 3600)
    ),
    source!(
        "jian.beijing",
        "beijing",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "北京市地震局",
        Some(8 * 3600)
    ),
    source!(
        "jian.ningxia",
        "ningxia",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "宁夏地震局",
        Some(8 * 3600)
    ),
    source!(
        "jian.cwa",
        "cwa",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "台湾中央气象署速报",
        Some(8 * 3600)
    ),
    source!(
        "jian.jma",
        "jma",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "日本气象厅地震情报",
        Some(8 * 3600)
    ),
    source!(
        "jian.hko",
        "hko",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "香港天文台",
        Some(8 * 3600)
    ),
    source!(
        "jian.kma",
        "kma",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "韩国气象厅报告",
        Some(8 * 3600)
    ),
    source!(
        "jian.tmd",
        "tmd",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "泰国气象局 (TMD)",
        Some(8 * 3600)
    ),
    source!(
        "jian.mmd",
        "mmd",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "马来西亚气象局 (MMD)",
        Some(8 * 3600)
    ),
    source!(
        "jian.bmkg",
        "bmkg",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "印尼气象局 (BMKG)",
        Some(8 * 3600)
    ),
    source!(
        "jian.geonet",
        "geonet",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "新西兰 GeoNet",
        Some(8 * 3600)
    ),
    source!(
        "jian.usgs",
        "usgs",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "USGS",
        Some(8 * 3600)
    ),
    source!(
        "jian.emsc",
        "emsc",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "EMSC",
        Some(8 * 3600)
    ),
    source!(
        "jian.gfz",
        "gfz",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "GFZ",
        Some(8 * 3600)
    ),
    source!(
        "jian.bcsf",
        "bcsf",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "BCSF",
        Some(8 * 3600)
    ),
    source!(
        "jian.ingv",
        "ingv",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "意大利 INGV",
        Some(8 * 3600)
    ),
    source!(
        "jian.usp",
        "usp",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "USP",
        Some(8 * 3600)
    ),
    source!(
        "jian.afad",
        "afad",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "土耳其 AFAD",
        Some(8 * 3600)
    ),
    source!(
        "jian.ga",
        "ga",
        JianProject,
        EarthquakeReport,
        "jian-earthquake-report",
        "地震信息",
        "澳大利亚地质局 (GA)",
        Some(8 * 3600)
    ),
    // --- Jian Project 气象预警 / 海啸 / 台风 ---
    source!(
        "jian.weather",
        "weather",
        JianProject,
        WeatherWarning,
        "jian-weather-warning",
        "气象预警",
        "中国气象局气象预警",
        Some(8 * 3600)
    ),
    source!(
        "jian.nmefc-tsunami",
        "nmefc-tsunami",
        JianProject,
        Tsunami,
        "jian-tsunami",
        "海啸",
        "自然资源部海啸预警中心",
        Some(8 * 3600)
    ),
    source!(
        "jian.cwa-tsunami",
        "cwa-tsunami",
        JianProject,
        Tsunami,
        "jian-tsunami",
        "海啸",
        "台湾中央气象署海啸",
        Some(8 * 3600)
    ),
    source!(
        "jian.jma-tsunami",
        "jma-tsunami",
        JianProject,
        Tsunami,
        "jian-tsunami",
        "海啸",
        "日本气象厅津波警报",
        Some(8 * 3600)
    ),
    source!(
        "jian.usgs-tsunami",
        "usgs-tsunami",
        JianProject,
        Tsunami,
        "jian-tsunami",
        "海啸",
        "NOAA/USGS 海啸预警",
        Some(8 * 3600)
    ),
    source!(
        "jian.typhoon",
        "typhoon",
        JianProject,
        Typhoon,
        "jian-typhoon",
        "台风",
        "西太平洋及南海活跃台风",
        Some(8 * 3600)
    ),
    // --- FAN Studio 历史兼容来源（上游已停运，不展示于前端选项） ---
    source!(
        legacy
        "fanstudio.cea",
        "cea",
        FanStudio,
        EarthquakeWarning,
        "fanstudio-earthquake-warning",
        "FAN Studio 地震预警",
        "中国地震预警网",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.cea-pr",
        "cea-pr",
        FanStudio,
        EarthquakeWarning,
        "fanstudio-earthquake-warning",
        "FAN Studio 地震预警",
        "中国地震预警网省级网",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.cwa-eew",
        "cwa-eew",
        FanStudio,
        EarthquakeWarning,
        "fanstudio-earthquake-warning",
        "FAN Studio 地震预警",
        "台湾气象署预警",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.jma",
        "jma",
        FanStudio,
        EarthquakeWarning,
        "fanstudio-earthquake-warning",
        "FAN Studio 地震预警",
        "日本气象厅预警",
        Some(9 * 3600)
    ),
    source!(
        legacy
        "fanstudio.sa",
        "sa",
        FanStudio,
        EarthquakeWarning,
        "fanstudio-earthquake-warning",
        "FAN Studio 地震预警",
        "ShakeAlert",
        None
    ),
    source!(
        legacy
        "fanstudio.kma-eew",
        "kma-eew",
        FanStudio,
        EarthquakeWarning,
        "fanstudio-earthquake-warning",
        "FAN Studio 地震预警",
        "韩国气象厅预警",
        Some(9 * 3600)
    ),
    source!(
        legacy
        "fanstudio.cenc",
        "cenc",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "中国地震台网测定",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.ningxia",
        "ningxia",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "宁夏地震局",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.guangxi",
        "guangxi",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "广西地震局",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.shanxi",
        "shanxi",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "山西地震局",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.beijing",
        "beijing",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "北京地震局",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.yunnan",
        "yunnan",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "云南地震局",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.cwa",
        "cwa",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "台湾气象署报告",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.hko",
        "hko",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "香港天文台",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.usgs",
        "usgs",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "USGS",
        None
    ),
    source!(
        legacy
        "fanstudio.emsc",
        "emsc",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "EMSC",
        None
    ),
    source!(
        legacy
        "fanstudio.bcsf",
        "bcsf",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "BCSF",
        None
    ),
    source!(
        legacy
        "fanstudio.gfz",
        "gfz",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "GFZ",
        None
    ),
    source!(
        legacy
        "fanstudio.usp",
        "usp",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "USP",
        None
    ),
    source!(
        legacy
        "fanstudio.kma",
        "kma",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "韩国气象厅报告",
        Some(9 * 3600)
    ),
    source!(
        legacy
        "fanstudio.fssn",
        "fssn",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "FSSN",
        None
    ),
    source!(
        legacy
        "fanstudio.fssn-cmt",
        "fssn-cmt",
        FanStudio,
        EarthquakeReport,
        "fanstudio-earthquake-report",
        "地震信息",
        "FSSN CMT",
        None
    ),
    source!(
        legacy
        "fanstudio.weatheralarm",
        "weatheralarm",
        FanStudio,
        WeatherWarning,
        "fanstudio-weather-warning",
        "气象预警",
        "中国气象局气象预警",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.tsunami",
        "tsunami",
        FanStudio,
        Tsunami,
        "fanstudio-tsunami",
        "海啸",
        "自然资源部海啸预警中心",
        Some(8 * 3600)
    ),
    source!(
        legacy
        "fanstudio.typhoon",
        "typhoon",
        FanStudio,
        Typhoon,
        "fanstudio-typhoon",
        "台风",
        "中国气象局活跃台风",
        Some(8 * 3600)
    ),
];

/// 按全局唯一来源 ID 查找定义（包含已停运的历史来源）
pub(crate) fn find(id: &str) -> Option<&'static SourceDefinition> {
    SOURCES.iter().find(|source| source.id == id)
}

/// 按渠道与上游源键查找定义
pub(crate) fn find_provider(
    channel: ProviderChannel,
    provider_key: &str,
) -> Option<&'static SourceDefinition> {
    SOURCES
        .iter()
        .find(|source| source.channel == channel && source.provider_key == provider_key)
}

/// 将已停运的旧 FAN Studio 来源 ID 映射到等价的 Jian Project 来源 ID，
/// 用于保障存量白名单订阅在切换至 Jian Project 后仍能持续命中推送
pub(crate) fn legacy_equivalent(legacy_id: &str) -> Option<&'static str> {
    match legacy_id {
        "fanstudio.cea" => Some("jian.cea"),
        "fanstudio.cea-pr" => Some("jian.cea-pr"),
        "fanstudio.cwa-eew" => Some("jian.cwa-eew"),
        "fanstudio.jma" => Some("jian.jma-eew"),
        "fanstudio.sa" => Some("jian.sa"),
        "fanstudio.kma-eew" => Some("jian.kma-eew"),
        "fanstudio.cenc" => Some("jian.cenc"),
        "fanstudio.ningxia" => Some("jian.ningxia"),
        "fanstudio.shanxi" => Some("jian.shanxi"),
        "fanstudio.beijing" => Some("jian.beijing"),
        "fanstudio.yunnan" => Some("jian.yunnan"),
        "fanstudio.cwa" => Some("jian.cwa"),
        "fanstudio.hko" => Some("jian.hko"),
        "fanstudio.usgs" => Some("jian.usgs"),
        "fanstudio.emsc" => Some("jian.emsc"),
        "fanstudio.bcsf" => Some("jian.bcsf"),
        "fanstudio.gfz" => Some("jian.gfz"),
        "fanstudio.usp" => Some("jian.usp"),
        "fanstudio.kma" => Some("jian.kma"),
        "fanstudio.weatheralarm" => Some("jian.weather"),
        "fanstudio.tsunami" => Some("jian.nmefc-tsunami"),
        "fanstudio.typhoon" => Some("jian.typhoon"),
        _ => None,
    }
}

/// 返回前端订阅界面展示的活跃灾种与来源分组（过滤已停运的历史来源）
pub(crate) fn category_options() -> Vec<CategoryOption> {
    DisasterCategory::ALL
        .into_iter()
        .map(|category| {
            let mut source_groups = Vec::<SourceGroup>::new();
            for source in SOURCES
                .iter()
                .filter(|source| !source.legacy && source.category == category)
            {
                if let Some(group) = source_groups
                    .iter_mut()
                    .find(|group| group.id == source.group_id)
                {
                    group.sources.push(SourceOption {
                        id: source.id,
                        label: source.label,
                    });
                } else {
                    source_groups.push(SourceGroup {
                        id: source.group_id,
                        label: source.group_label,
                        sources: vec![SourceOption {
                            id: source.id,
                            label: source.label,
                        }],
                    });
                }
            }
            CategoryOption {
                id: category.as_str(),
                label: category.label(),
                source_groups,
                default_alert: AlertRule::default_for(category),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_are_unique_and_every_source_is_grouped() {
        let ids = SOURCES
            .iter()
            .map(|source| source.id)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids.len(), SOURCES.len());
        let provider_keys = SOURCES
            .iter()
            .map(|source| (source.channel, source.provider_key))
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(provider_keys.len(), SOURCES.len());
        let mut group_metadata = std::collections::HashMap::new();
        for source in SOURCES {
            let metadata = (source.category, source.group_label);
            assert_eq!(
                group_metadata.entry(source.group_id).or_insert(metadata),
                &metadata
            );
            assert_eq!(
                default_utc_offset_seconds(source.id),
                source.default_utc_offset_seconds
            );
            assert!(
                source
                    .default_utc_offset_seconds
                    .is_none_or(|offset| matches!(offset, 28_800 | 32_400))
            );
        }
        let active_count = SOURCES.iter().filter(|source| !source.legacy).count();
        assert_eq!(
            category_options()
                .iter()
                .flat_map(|category| &category.source_groups)
                .map(|group| group.sources.len())
                .sum::<usize>(),
            active_count
        );
        assert!(
            category_options()
                .iter()
                .all(|category| !category.source_groups.is_empty()),
            "every disaster category must expose at least one active source"
        );
    }

    #[test]
    fn source_time_contracts_are_declared_in_the_registry() {
        assert_eq!(default_utc_offset_seconds("wolfx.jma_eew"), Some(32_400));
        assert_eq!(
            default_utc_offset_seconds("fanstudio.weatheralarm"),
            Some(28_800)
        );
        assert_eq!(default_utc_offset_seconds("fanstudio.usgs"), None);
        assert_eq!(
            default_utc_offset_seconds("fanstudio.tsunami"),
            Some(28_800)
        );
        assert_eq!(
            default_utc_offset_seconds("fanstudio.typhoon"),
            Some(28_800)
        );
        assert_eq!(default_utc_offset_seconds("jian.cenc"), Some(28_800));
        assert_eq!(default_utc_offset_seconds("jian.weather"), Some(28_800));
        assert_eq!(default_utc_offset_seconds("jian.typhoon"), Some(28_800));
    }

    #[test]
    fn legacy_aliases_target_active_jian_sources_in_the_same_category() {
        for source in SOURCES.iter().filter(|source| source.legacy) {
            if let Some(target_id) = legacy_equivalent(source.id) {
                let target = find(target_id);
                assert!(
                    matches!(
                        target,
                        Some(target)
                            if !target.legacy
                                && target.channel == ProviderChannel::JianProject
                                && target.category == source.category
                    ),
                    "legacy alias {} -> {} is invalid",
                    source.id,
                    target_id
                );
            }
        }
    }
}
