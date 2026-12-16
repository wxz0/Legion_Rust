use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct OverlayConfig {
    pub enabled: bool,
    pub display_mode: OverlayDisplayMode,
    pub layout: OverlayLayout,
    pub font_size: OverlayFontSize,
    pub anchor: OverlayAnchor,
    pub custom_x: i32,
    pub custom_y: i32,
    pub opacity_percent: u8,
    pub refresh_interval_ms: u32,
    pub hotkey_enabled: bool,
    pub hotkey_key: char,
    pub metrics: OverlayMetrics,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            display_mode: OverlayDisplayMode::Always,
            layout: OverlayLayout::Horizontal,
            font_size: OverlayFontSize::Medium,
            anchor: OverlayAnchor::TopLeft,
            custom_x: 0,
            custom_y: 0,
            opacity_percent: 80,
            refresh_interval_ms: 1000,
            hotkey_enabled: true,
            hotkey_key: 'O',
            metrics: OverlayMetrics::default(),
        }
    }
}

impl OverlayConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(40..=95).contains(&self.opacity_percent) {
            return Err("overlay opacity must be between 40% and 95%");
        }
        if !matches!(self.refresh_interval_ms, 500 | 1000 | 2000) {
            return Err("overlay refresh interval must be 500, 1000, or 2000 ms");
        }
        if !(self.hotkey_key.is_ascii_uppercase() || self.hotkey_key.is_ascii_digit()) {
            return Err("overlay hotkey must use an uppercase ASCII letter or digit");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayDisplayMode {
    #[default]
    Always,
    OnlyInGame,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayLayout {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayFontSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayAnchor {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Custom,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct OverlayMetrics {
    pub clock: bool,
    pub fps: bool,
    pub one_percent_low: bool,
    pub cpu_mhz: bool,
    pub cpu_percent: bool,
    pub cpu_celsius: bool,
    pub cpu_fan_rpm: bool,
    pub gpu_mhz: bool,
    pub gpu_percent: bool,
    pub gpu_celsius: bool,
    pub gpu_power: bool,
    pub gpu_fan_rpm: bool,
    pub gpu_vram_percent: bool,
    pub memory_mhz: bool,
    pub memory_percent: bool,
}

impl Default for OverlayMetrics {
    fn default() -> Self {
        Self {
            clock: false,
            fps: true,
            one_percent_low: true,
            cpu_mhz: true,
            cpu_percent: true,
            cpu_celsius: false,
            cpu_fan_rpm: false,
            gpu_mhz: true,
            gpu_percent: true,
            gpu_celsius: false,
            gpu_power: true,
            gpu_fan_rpm: false,
            gpu_vram_percent: true,
            memory_mhz: false,
            memory_percent: true,
        }
    }
}

impl OverlayMetrics {
    pub fn needs_gpu_poll(self) -> bool {
        self.gpu_mhz
            || self.gpu_percent
            || self.gpu_celsius
            || self.gpu_power
            || self.gpu_vram_percent
    }

    pub fn needs_fps(self) -> bool {
        self.fps || self.one_percent_low
    }

    pub fn any_enabled(self) -> bool {
        self.clock
            || self.needs_fps()
            || self.cpu_mhz
            || self.cpu_percent
            || self.cpu_celsius
            || self.cpu_fan_rpm
            || self.needs_gpu_poll()
            || self.gpu_fan_rpm
            || self.memory_mhz
            || self.memory_percent
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct OverlayStatus {
    pub enabled: bool,
    pub visible: bool,
    pub drag_unlocked: bool,
    pub fps_active: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive_fullscreen: bool,
    pub config_revision: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate_and_invalid_values_are_rejected() {
        let mut config = OverlayConfig::default();
        assert!(!config.enabled);
        assert_eq!(config.opacity_percent, 80);
        assert_eq!(config.refresh_interval_ms, 1000);
        assert_eq!(config.hotkey_key, 'O');
        assert!(config.metrics.needs_fps() && config.metrics.needs_gpu_poll());
        assert!(config.validate().is_ok());
        for opacity in [39, 96] {
            config.opacity_percent = opacity;
            assert!(config.validate().is_err());
        }
        for opacity in [40, 95] {
            config.opacity_percent = opacity;
            assert!(config.validate().is_ok());
        }
        config.refresh_interval_ms = 750;
        assert!(config.validate().is_err());
        config.refresh_interval_ms = 500;
        config.hotkey_key = '+';
        assert!(config.validate().is_err());
    }

    #[test]
    fn the_wmi_gpu_fan_does_not_require_a_gpu_poll() {
        let metrics = OverlayMetrics {
            gpu_fan_rpm: true,
            fps: false,
            one_percent_low: false,
            cpu_mhz: false,
            cpu_percent: false,
            gpu_mhz: false,
            gpu_percent: false,
            gpu_power: false,
            gpu_vram_percent: false,
            memory_percent: false,
            ..Default::default()
        };
        assert!(metrics.any_enabled());
        assert!(!metrics.needs_gpu_poll());
        assert!(!metrics.needs_fps());
        assert!(
            !OverlayMetrics {
                gpu_fan_rpm: false,
                ..metrics
            }
            .any_enabled()
        );
    }
}
