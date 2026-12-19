use serde::{Deserialize, Serialize};

pub const MAX_VIEWS_PER_PLUGIN: usize = 4;
pub const MAX_CONTROLS_PER_VIEW: usize = 16;
pub const MAX_SELECT_OPTIONS: usize = 12;
pub const MAX_DIRECTORIES_PER_CONTROL: usize = 32;
pub const MAX_INPUT_LEN: usize = 256;
pub const MAX_ID_LEN: usize = 48;
pub const MAX_LABEL_LEN: usize = 64;
pub const MAX_TEXT_LEN: usize = 256;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UiSlot {
    Sidebar,
    Dashboard,
    Performance,
    Gpu,
    Battery,
    Keyboard,
    Automation,
    #[serde(rename = "game_scheduler.discovery")]
    GameSchedulerDiscovery,
}

impl UiSlot {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sidebar => "sidebar",
            Self::Dashboard => "dashboard",
            Self::Performance => "performance",
            Self::Gpu => "gpu",
            Self::Battery => "battery",
            Self::Keyboard => "keyboard",
            Self::Automation => "automation",
            Self::GameSchedulerDiscovery => "game_scheduler.discovery",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sidebar" => Some(Self::Sidebar),
            "dashboard" => Some(Self::Dashboard),
            "performance" => Some(Self::Performance),
            "gpu" => Some(Self::Gpu),
            "battery" => Some(Self::Battery),
            "keyboard" => Some(Self::Keyboard),
            "automation" => Some(Self::Automation),
            "game_scheduler.discovery" => Some(Self::GameSchedulerDiscovery),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UiBadgeTone {
    #[default]
    Neutral,
    Accent,
    Positive,
    Warning,
}

impl UiBadgeTone {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Accent => "accent",
            Self::Positive => "positive",
            Self::Warning => "warning",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "neutral" => Some(Self::Neutral),
            "accent" => Some(Self::Accent),
            "positive" => Some(Self::Positive),
            "warning" => Some(Self::Warning),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UiOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UiDirectoryEntry {
    pub path: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiControl {
    Toggle {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        value: bool,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Select {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        options: Vec<UiOption>,
        value: String,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Slider {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        min: i32,
        max: i32,
        #[serde(default = "default_step")]
        step: i32,
        value: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Button {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        danger: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm_text: Option<String>,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Input {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default)]
        value: String,
        #[serde(default = "default_input_max_len")]
        max_len: u16,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Progress {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        value: u8,
        #[serde(default)]
        tone: UiBadgeTone,
    },
    DirectoryList {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default)]
        items: Vec<UiDirectoryEntry>,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Text {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        text: String,
    },
    Badge {
        id: String,
        label: String,
        #[serde(default)]
        tone: UiBadgeTone,
    },
}

impl UiControl {
    pub fn id(&self) -> &str {
        match self {
            Self::Toggle { id, .. }
            | Self::Select { id, .. }
            | Self::Slider { id, .. }
            | Self::Button { id, .. }
            | Self::Input { id, .. }
            | Self::Progress { id, .. }
            | Self::DirectoryList { id, .. }
            | Self::Text { id, .. }
            | Self::Badge { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum UiActionValue {
    Trigger,
    Bool(bool),
    String(String),
    Int(i32),
    DirectoryAdd(String),
    DirectoryRemove(String),
    DirectoryToggle { path: String, enabled: bool },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UiContribution {
    pub plugin_id: String,
    pub id: String,
    pub slot: UiSlot,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub controls: Vec<UiControl>,
}

pub fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ID_LEN
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.')
        })
}

pub fn valid_label(value: &str) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= MAX_LABEL_LEN
        && !value.chars().any(char::is_control)
}

pub fn valid_text(value: &str) -> bool {
    value.chars().count() <= MAX_TEXT_LEN && !value.chars().any(|ch| ch.is_control() && ch != '\n')
}

pub fn valid_icon_name(icon: &str) -> bool {
    matches!(
        icon,
        "extension"
            | "spark"
            | "sliders"
            | "bolt"
            | "gauge"
            | "battery"
            | "keyboard"
            | "display"
            | "shield"
            | "game"
    )
}

pub fn validate_contribution(contribution: &UiContribution) -> Result<(), &'static str> {
    if !valid_identifier(&contribution.plugin_id) || !valid_identifier(&contribution.id) {
        return Err("invalid plugin UI identifier");
    }
    if !valid_label(&contribution.title) {
        return Err("invalid plugin UI title");
    }
    if let Some(summary) = &contribution.summary
        && !valid_text(summary)
    {
        return Err("invalid plugin UI summary");
    }
    if let Some(icon) = &contribution.icon
        && !valid_icon_name(icon)
    {
        return Err("unsupported plugin UI icon");
    }
    if contribution.controls.len() > MAX_CONTROLS_PER_VIEW {
        return Err("too many plugin UI controls");
    }
    let mut seen_ids = std::collections::BTreeSet::new();
    for control in &contribution.controls {
        if !valid_identifier(control.id()) || !seen_ids.insert(control.id()) {
            return Err("invalid or duplicate plugin UI control id");
        }
        match control {
            UiControl::Toggle {
                label, description, ..
            } => {
                if !valid_label(label) {
                    return Err("invalid control label");
                }
                if let Some(description) = description
                    && !valid_text(description)
                {
                    return Err("invalid control description");
                }
            }
            UiControl::Button {
                label,
                description,
                confirm_text,
                ..
            } => {
                if !valid_label(label) {
                    return Err("invalid control label");
                }
                if let Some(description) = description
                    && !valid_text(description)
                {
                    return Err("invalid control description");
                }
                if let Some(confirm_text) = confirm_text
                    && (confirm_text.trim().is_empty() || !valid_text(confirm_text))
                {
                    return Err("invalid button confirm text");
                }
            }
            UiControl::Input {
                label,
                description,
                placeholder,
                value,
                max_len,
                ..
            } => {
                if !valid_label(label) {
                    return Err("invalid input label");
                }
                if let Some(description) = description
                    && !valid_text(description)
                {
                    return Err("invalid input description");
                }
                if let Some(placeholder) = placeholder
                    && !valid_label(placeholder)
                {
                    return Err("invalid input placeholder");
                }
                let max_len = usize::from(*max_len);
                if max_len == 0 || max_len > MAX_INPUT_LEN {
                    return Err("invalid input max_len");
                }
                if value.chars().count() > max_len || value.chars().any(char::is_control) {
                    return Err("invalid input value");
                }
            }
            UiControl::Progress {
                label,
                detail,
                value,
                ..
            } => {
                if !valid_label(label) {
                    return Err("invalid progress label");
                }
                if let Some(detail) = detail
                    && !valid_text(detail)
                {
                    return Err("invalid progress detail");
                }
                if *value > 100 {
                    return Err("invalid progress value");
                }
            }
            UiControl::DirectoryList {
                label,
                description,
                items,
                ..
            } => {
                if !valid_label(label) {
                    return Err("invalid directory list label");
                }
                if let Some(description) = description
                    && !valid_text(description)
                {
                    return Err("invalid directory list description");
                }
                if items.len() > MAX_DIRECTORIES_PER_CONTROL {
                    return Err("too many directories");
                }
                let mut seen_paths = std::collections::BTreeSet::new();
                for item in items {
                    let trimmed = item.path.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > 1024
                        || trimmed.chars().any(char::is_control)
                        || !seen_paths.insert(trimmed.replace('/', "\\").to_lowercase())
                    {
                        return Err("invalid or duplicate directory entry");
                    }
                }
            }
            UiControl::Select {
                label,
                description,
                options,
                value,
                ..
            } => {
                if !valid_label(label) {
                    return Err("invalid select label");
                }
                if let Some(description) = description
                    && !valid_text(description)
                {
                    return Err("invalid select description");
                }
                if options.is_empty() || options.len() > MAX_SELECT_OPTIONS {
                    return Err("invalid select options count");
                }
                let mut seen_values = std::collections::BTreeSet::new();
                for option in options {
                    if option.value.is_empty()
                        || option.value.chars().count() > MAX_LABEL_LEN
                        || option.value.chars().any(char::is_control)
                        || !valid_label(&option.label)
                        || !seen_values.insert(option.value.as_str())
                    {
                        return Err("invalid select option");
                    }
                }
                if !seen_values.contains(value.as_str()) {
                    return Err("select value not in options");
                }
            }
            UiControl::Slider {
                label,
                description,
                min,
                max,
                step,
                value,
                unit,
                ..
            } => {
                if !valid_label(label) {
                    return Err("invalid slider label");
                }
                if let Some(description) = description
                    && !valid_text(description)
                {
                    return Err("invalid slider description");
                }
                if *step <= 0 || *min > *max || !(*min..=*max).contains(value) {
                    return Err("invalid slider range or value");
                }
                if let Some(unit) = unit
                    && (unit.chars().count() > 16 || unit.chars().any(char::is_control))
                {
                    return Err("invalid slider unit");
                }
            }
            UiControl::Text { label, text, .. } => {
                if let Some(label) = label
                    && !valid_label(label)
                {
                    return Err("invalid text label");
                }
                if !valid_text(text) {
                    return Err("invalid text content");
                }
            }
            UiControl::Badge { label, .. } => {
                if !valid_label(label) {
                    return Err("invalid badge label");
                }
            }
        }
    }
    Ok(())
}

const fn default_true() -> bool {
    true
}

const fn default_step() -> i32 {
    1
}

const fn default_input_max_len() -> u16 {
    128
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_all_control_kinds_and_parses_slots_and_tones() {
        let view = UiContribution {
            plugin_id: "quick-controls".into(),
            id: "main".into(),
            slot: UiSlot::Sidebar,
            title: "快捷控制".into(),
            summary: Some("通过插件控制常用模式".into()),
            icon: Some("sliders".into()),
            controls: vec![
                UiControl::Badge {
                    id: "status".into(),
                    label: "运行中".into(),
                    tone: UiBadgeTone::Positive,
                },
                UiControl::Toggle {
                    id: "eco".into(),
                    label: "电池养护".into(),
                    description: Some("限制充电阈值以保护电池".into()),
                    value: true,
                    enabled: true,
                },
                UiControl::Select {
                    id: "mode".into(),
                    label: "性能模式".into(),
                    description: None,
                    options: vec![
                        UiOption {
                            value: "quiet".into(),
                            label: "安静".into(),
                        },
                        UiOption {
                            value: "balanced".into(),
                            label: "均衡".into(),
                        },
                    ],
                    value: "balanced".into(),
                    enabled: true,
                },
                UiControl::Slider {
                    id: "threshold".into(),
                    label: "温控阈值".into(),
                    description: None,
                    min: 60,
                    max: 95,
                    step: 5,
                    value: 80,
                    unit: Some("°C".into()),
                    enabled: true,
                },
                UiControl::Button {
                    id: "apply".into(),
                    label: "立即切换安静".into(),
                    description: None,
                    danger: false,
                    confirm_text: Some("确认切换至安静模式？".into()),
                    enabled: true,
                },
                UiControl::Input {
                    id: "filter".into(),
                    label: "过滤关键字".into(),
                    description: Some("按名称过滤".into()),
                    placeholder: Some("输入关键词".into()),
                    value: "demo".into(),
                    max_len: 64,
                    enabled: true,
                },
                UiControl::Progress {
                    id: "scan-progress".into(),
                    label: "扫描进度".into(),
                    detail: Some("正在索引 65%".into()),
                    value: 65,
                    tone: UiBadgeTone::Accent,
                },
                UiControl::DirectoryList {
                    id: "dirs".into(),
                    label: "额外目录".into(),
                    description: Some("选择自定义扫描目录".into()),
                    items: vec![UiDirectoryEntry {
                        path: r"D:\Games".into(),
                        enabled: true,
                    }],
                    enabled: true,
                },
                UiControl::Text {
                    id: "note".into(),
                    label: Some("当前状态".into()),
                    text: "均衡模式".into(),
                },
            ],
        };
        validate_contribution(&view).unwrap();
        assert_eq!(UiSlot::parse("sidebar"), Some(UiSlot::Sidebar));
        assert_eq!(UiSlot::parse("dashboard"), Some(UiSlot::Dashboard));
        assert_eq!(UiSlot::parse("automation"), Some(UiSlot::Automation));
        assert_eq!(
            UiSlot::parse("game_scheduler.discovery"),
            Some(UiSlot::GameSchedulerDiscovery)
        );
        assert_eq!(UiBadgeTone::parse("positive"), Some(UiBadgeTone::Positive));
    }

    #[test]
    fn rejects_invalid_select_value_and_unknown_icon() {
        let bad_icon = UiContribution {
            plugin_id: "demo".into(),
            id: "main".into(),
            slot: UiSlot::Dashboard,
            title: "Demo".into(),
            summary: None,
            icon: Some("not-a-real-icon".into()),
            controls: Vec::new(),
        };
        assert!(validate_contribution(&bad_icon).is_err());

        let bad_select = UiContribution {
            plugin_id: "demo".into(),
            id: "main".into(),
            slot: UiSlot::Dashboard,
            title: "Demo".into(),
            summary: None,
            icon: None,
            controls: vec![UiControl::Select {
                id: "mode".into(),
                label: "模式".into(),
                description: None,
                options: vec![UiOption {
                    value: "quiet".into(),
                    label: "安静".into(),
                }],
                value: "performance".into(),
                enabled: true,
            }],
        };
        assert!(validate_contribution(&bad_select).is_err());
    }
}
