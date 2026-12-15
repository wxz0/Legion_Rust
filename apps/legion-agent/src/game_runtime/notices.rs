//! Translates scheduler events into passive, localized Agent notifications.
use std::time::Duration;

use legion_agent::popup::{PopupAccent, PopupHost, PopupNotice};
use legion_common::{
    PerformanceMode, Snapshot,
    game_scheduler::{
        ActiveGameSummary, GameProfileSpec, GameSchedulerConfig, GameSource, GameTargetMode,
        MemoryCleanupMode, TriStateAction,
    },
};
use legion_protocol::ApiError;
use legion_service::game_scheduler::PopupSink;

pub(super) struct Notices {
    host: Option<PopupHost>,
    mock: bool,
}

impl Notices {
    pub(super) fn new(host: Option<PopupHost>, mock: bool) -> Self {
        Self { host, mock }
    }

    pub(super) fn preview(&self, config: &GameSchedulerConfig) -> Result<(), ApiError> {
        let game = ActiveGameSummary {
            display_name: "示例游戏".into(),
            executable: "example.exe".into(),
            source: GameSource::Profile,
        };
        let notice = entering_notice(
            &game,
            &config.default_profile,
            Duration::from_secs(config.popup.duration_seconds.into()),
            false,
        );
        if self.mock {
            tracing::info!(title = %notice.title, headline = %notice.headline, "mock game popup preview (silent)");
            return Ok(());
        }
        self.host
            .as_ref()
            .filter(|host| host.show(notice))
            .map(|_| ())
            .ok_or(ApiError::Backend)
    }
}

impl PopupSink for Notices {
    fn entering(&self, game: &ActiveGameSummary, duration: Duration, blocked: bool) {
        self.preparing(game, &GameProfileSpec::default(), duration, blocked);
    }

    fn preparing(
        &self,
        game: &ActiveGameSummary,
        spec: &GameProfileSpec,
        duration: Duration,
        blocked: bool,
    ) {
        if let Some(host) = &self.host {
            host.show(entering_notice(game, spec, duration, blocked));
        }
    }

    fn prepared(
        &self,
        game: &ActiveGameSummary,
        duration: Duration,
        blocked: bool,
        snapshot: &Snapshot,
        reclaimed: Option<u32>,
    ) {
        if let Some(host) = &self.host {
            let mode = if snapshot
                .advanced
                .custom_power
                .as_ref()
                .is_some_and(|power| power.active)
            {
                "自定义模式"
            } else {
                match snapshot.performance_mode {
                    Some(PerformanceMode::Quiet) => "安静模式",
                    Some(PerformanceMode::Balanced) => "均衡模式",
                    Some(PerformanceMode::Performance) => "野兽模式",
                    None => "当前模式未知",
                }
            };
            host.update_if_visible(PopupNotice {
                title: if blocked {
                    "Legion Rust · 电池模式已限档"
                } else {
                    "Legion Rust · 游戏调度"
                }
                .into(),
                headline: format!("{} · {}", game.display_name, mode),
                detail: reclaimed.map_or_else(
                    || {
                        if blocked {
                            "未确认接入交流电，未尝试升档".into()
                        } else {
                            String::new()
                        }
                    },
                    |amount| format!("已释放内存 {amount} MB"),
                ),
                accent: if blocked {
                    PopupAccent::BatteryLimited
                } else {
                    PopupAccent::Boost
                },
                duration_secs: duration.as_secs() as u8,
            });
        }
    }

    fn restored(&self, duration: Duration) {
        if let Some(host) = &self.host {
            host.show(PopupNotice {
                title: "Legion Rust · 游戏会话已结束".into(),
                headline: "已恢复由游戏调度接管的设置".into(),
                detail: "保留了您手动修改的设置".into(),
                accent: PopupAccent::Restored,
                duration_secs: duration.as_secs() as u8,
            });
        }
    }
}

fn entering_notice(
    game: &ActiveGameSummary,
    spec: &GameProfileSpec,
    duration: Duration,
    blocked: bool,
) -> PopupNotice {
    let mode = if blocked {
        "电池限档"
    } else {
        match &spec.target_mode {
            GameTargetMode::KeepCurrent => "保持当前模式",
            GameTargetMode::Balanced => "均衡模式",
            GameTargetMode::Performance => "野兽模式",
            GameTargetMode::Custom(_) => "自定义模式",
        }
    };
    let mut actions = Vec::new();
    if spec.memory_cleanup != MemoryCleanupMode::Disabled {
        actions.push("清理内存".to_owned());
    }
    for (target, name) in [
        (spec.fn_lock, "Fn 锁"),
        (spec.touchpad_lock, "触控板锁"),
        (spec.win_key_lock, "Win 键锁"),
    ] {
        if target != TriStateAction::Keep {
            actions.push(if target == TriStateAction::Enable {
                format!("开启{name}")
            } else {
                format!("关闭{name}")
            });
        }
    }
    PopupNotice {
        title: "Legion Rust · 即将应用游戏设置".into(),
        headline: format!("{} → {}", game.display_name, mode),
        detail: actions.join(" · "),
        accent: if blocked {
            PopupAccent::BatteryLimited
        } else {
            PopupAccent::Boost
        },
        duration_secs: duration.as_secs() as u8,
    }
}
