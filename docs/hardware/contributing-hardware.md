# 新机型硬件探测与适配贡献指南

**简体中文** | [English](../en/hardware/contributing-hardware.md)

即使你不熟悉 Rust，也可以通过提供本机的**只读硬件探测信息**，极大帮助 Legion Rust 适配更多联想拯救者机型与 BIOS 版本。本文说明安全采集、脱敏检查、提交适配 Issue 与编写 BIOS Quirks 规则的完整流程。

---

## 1. 第一步：安全采集只读探测信息

以下两种方式均为**纯只读操作**，不会向 BIOS / EC / 显卡写入任何数据：

- **方式 A（Agent 正在运行时，推荐）**：
  - 在桌面端打开 **「设置与诊断」** 点击导出诊断 JSON；或
  - 在命令行执行：
    ```powershell
    LegionCLI diagnose > diagnose.json
    ```
- **方式 B（Agent 未运行或刚下载/编译）**：
  ```powershell
  # 以管理员权限运行可同时探测需要提权的 WMI 能力表
  LegionAgent --probe > probe.json
  ```

> 提示：根 `.gitignore` 已自动忽略 `diagnose*.json`，在仓库目录下导出也不会误提交。

---

## 2. 第二步：提交前检查

在粘贴探测结果到 GitHub 前，请快速确认：

1. **隐私检查**：`diagnose` / `--probe` 默认已做脱敏处理，但仍请快速扫一眼 JSON，确认不含个人用户名、序列号或私有文件路径；
2. **记录环境状态**：注明你测试时是否接通交流电源（AC）、是否已暂停 Lenovo Vantage / Legion Zone / Legion Space；
3. **区分「正常 / 缺失 / 异常」**：
   - 哪些功能已实测正常（如性能模式切换、电池养护、刷新率、键盘背光、OSD）；
   - 哪些功能未显示、置灰或写入报错（附上具体报错文本）。

---

## 3. 第三步：提交硬件适配 Issue

前往 GitHub 新建 Issue，选择 **[新机型适配与 BIOS 兼容规则 / Hardware Support & BIOS Quirks](https://github.com/wxz0/Legion_Rust/issues/new?template=hardware_support.yml)** 模板，填入：
- 机器型号与 Machine Type（如 `Legion Y9000P IRX9 / 83DF`）；
- BIOS 版本（如 `N0CN24WW`）；
- 硬件表现说明与脱敏 JSON 输出。

维护者或社区开发者会据此判断：
- 属于**常规兼容验证** → 补充进 [已验证机型与兼容性说明](../guide/supported-devices.md)；
- 属于**特定 BIOS 固件缺陷** → 编写对应的 BIOS Quirks 规则；
- 属于**新代际 WMI / HID / EnergyDrv 接口差异** → 在 `legion-hal` / `legion-device` 补充动态探测与回退策略。

---

## 4. 第四步（进阶）：编写并验证 BIOS Quirks 规则

如果你已确认某款机型在特定 BIOS 版本下存在固件异常（例如旧版 BIOS 写入自定义风扇曲线会失效），可以直接编写 TOML 兼容规则并提交 PR：

1. 阅读 [BIOS 兼容规则（Quirks）](quirks.md) 了解全部允许字段与 `disable_features` 白名单；
2. 本地新建规则文件（例如 `my-quirk.toml`）：
   ```toml
   [[quirk]]
   id = "example-bios-disable-fan"
   model_prefix = "83DF"
   bios_prefix = "N0CN"
   bios_version_lt = 25
   disable_features = ["custom_fan_curve"]
   reason = "N0CN24WW 及更早版本写入 10 点风扇表会被固件忽略"
   ```
3. 使用内置校验与只读探测验证是否准确命中：
   ```powershell
   # 1. 校验语法、字段与白名单
   LegionAgent --validate-quirks my-quirk.toml

   # 2. 查看本机是否命中对应 quirk id（只读）
   LegionAgent --probe --quirks my-quirk.toml

   # 3. 实机加载验证（可选，确认预期行为正常）
   LegionAgent --quirks my-quirk.toml
   ```
4. 在 PR 中将规则整理进 `profiles/quirks/`（或在 Issue 中附上已校验的 TOML 与 `diagnose` 输出，由维护者协助集成与补齐单测）。

---

## 5. 第五步（开发者）：贡献接口档案与 HAL 适配

如果你熟悉 Windows WMI / `EnergyDrv` / HID 并愿意直接贡献代码适配：
- 可参考 [82WM 实机接口清单](hardware_interfaces_82wm.md) 记录新机型的 WMI 类、能力 ID 与权限矩阵；
- 严格遵循 [如何新增一个硬件控制项](../dev/adding-a-feature.md) 的分层规范，将硬件差异收敛在 `legion-hal` 与 `legion-device`，不要在 UI 或业务层硬编码机型判断；
- 所有新增逻辑必须保证 `--mock` 模式与 `cargo test --locked --workspace` 通过。
