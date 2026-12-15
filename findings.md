# Legion Rust 设计稿核对与实机发现

## 已完成的基线

- UI 提交为 `809d476`、`f356a2b`、`04b1385`。采用 Slint 1.19.1 软件渲染。上一轮 Release 模拟首页的私有提交内存约 10.5 MiB，峰值工作集约 32 MiB。
- 实机为 Legion R9000P ARX8，机型 82WM，BIOS LPCN65WW。管理员 Agent 下 Lenovo WMI、EnergyDrv 均就绪。用户已停止 LZService 和 LenovoVantageService。
- 实机写入和回读已验证安静、均衡、野兽、电池养护、快充设置位及 120/240 Hz 内屏刷新率。已恢复均衡、养护关闭、快充关闭及 240 Hz。App 到实机 Agent 的模式切换也通过。快充实际功率未测。
- 真机未报告可写功耗范围，当前只有固件风扇曲线可读。显卡保持独显直连，未测试需要重启的切换。真机未探测到当前实现支持的 RGB 键盘。

## 八个页面的缺口

| 页面 | 当前实现 | 待补或待验证 |
| --- | --- | --- |
| 性能总览 | CPU/GPU 温度、利用率、频率和双风扇转速已接线，模拟验证通过。电量、模式切换、折线和表格、暂停、CSV 已有 | 新遥测在 82WM 上的真实读数待验证。固件未下发功耗范围时已隐藏自定义切换按钮 |
| 自定义模式 | 按固件范围显示 PL1/PL2/TGP、保存和应用预设、查看固件风扇曲线 | 温度墙和可编辑 10 点曲线。82WM 尚无已验证的写入范围或曲线写回能力 |
| 显卡与显示 | 混合和独显切换入口、重启提示、内屏刷新率、独显采样开关 | 纯核显、独显占用进程与驱动重启、HDR、OD。混合与直连切换尚未做真机验证 |
| 电池与电源 | 电量、养护和快充控制 | 容量健康度、循环次数、充放电功率、关机 USB 和翻盖开机 |
| 键盘与外设 | 四区 RGB 独立静态色、Spectrum 亮度 | 白光背光、Spectrum 单键、Fn 锁、Win 键锁、触控板锁。当前机的键盘种类需继续核实 |
| 自动化调度 | 启用、规则和动作排序、触发器编辑、实时应用、TOML 导出 | 屏幕亮度动作。规则跨重启目前通过导出并用 `--automation FILE` 恢复 |
| 插件与扩展 | 脚本启停、重载、权限、近期事件日志、已生效的 BIOS 规则 | 日志目前集中展示。设计稿所述独立日志面板需确认展示层需求 |
| 设置与诊断 | 三态主题、自启、驱动状态、脱敏诊断导出、打开 Windows 服务 | 一键禁用和恢复联想服务、任务计划程序自启、语言设置。现有自启通过当前用户 Run 项，系统主题通过读取注册表更新 |

## 传感器接口线索

- Windows `PROCESSOR_POWER_INFORMATION.CurrentMhz` 是系统报告的处理器频率。合并多个逻辑处理器时按平均频率标注。 [Microsoft 文档](https://learn.microsoft.com/en-us/windows/win32/power/processor-power-information-str)
- NVIDIA NVAPI 已接入核心温度，可复用同一物理设备读取图形引擎利用率和实时核心频率。继续按需查询，避免唤醒休眠独显。 [NVIDIA 利用率接口](https://docs.nvidia.com/nvapi/group__gpupstate.html) [NVIDIA 时钟接口](https://docs.nvidia.com/nvapi/group__gpuclock.html)
- 联想 WMI 的 Other Method 提供 CPU 温度和风扇转速读取。旧机型也可能通过 Fan Method 提供 RPM。82WM 的曲线表中的 RPM 是档位目标，不能当作当前转速。 [同机型参考](https://github.com/johnfanv2/LenovoLegionLinux/blob/main/docs/compatible-models.md) [联想 WMI 接口观察记录](https://johnfanv2.github.io/LenovoLegionLinux/docs/FEATURES_AND_TESTING.html)
