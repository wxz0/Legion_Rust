# Legion Rust

面向联想拯救者的 Windows 性能控制工具。Agent 保持运行，桌面程序和 CLI 通过本机命名管道连接。工程包含三个可执行程序及十个分层库。

## 使用模拟设备

在两个 Windows 终端里分别运行以下命令。模拟设备的状态保存在 Agent 进程内。

```powershell
cargo run -p legion-agent -- --mock
```

```powershell
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock set-mode quiet
cargo run -p legion-cli -- --mock battery-conservation on
cargo run -p legion-cli -- --mock watch
cargo run -p legion-desktop -- --mock
```

## 真机探测与控制

`cargo run -p legion-agent -- --probe` 输出只读探测结果，包括机型、BIOS、驱动状态和冲突服务。
在同一个 Windows 登录会话内，以管理员身份运行 `cargo run -p legion-agent`，再从普通终端运行 `cargo run -p legion-cli -- status`。
真机写入根据运行时能力、供电和联想控制服务状态放行。

普通用户可运行 `cargo run -p legion-desktop` 打开性能总览。总览显示 CPU 使用率、NVIDIA GPU 温度、电池电量和驱动状态。Agent 在有订阅客户端时启动采样，最后一个订阅断开后停止。没有有效读数的项目显示短横线。

WMI 方法与 EnergyDrv 电池协议的参考版本为 [Lenovo Legion Toolkit ab16eb1](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/tree/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997)。[上游采用 GPLv3 并附带插件链接例外](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/blob/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997/LICENSE)。

### 高级控制

`LegionCLI status` 的 `advanced` 字段列出固件可读的功能、功耗范围和当前主屏可用刷新率。以下命令可先在模拟设备上运行。

```powershell
cargo run -p legion-cli -- --mock custom-mode
cargo run -p legion-cli -- --mock power-limit pl1 50
cargo run -p legion-cli -- --mock refresh-rate 165
cargo run -p legion-cli -- --mock graphics-mode hybrid
cargo run -p legion-cli -- --mock keyboard-color 80c8ff
cargo run -p legion-cli -- --mock keyboard-brightness 2
```

自定义功耗写入要求设备已处于自定义模式并连接交流电源。每次写入都会重新读取固件范围和步长。显示器控制使用 Windows 枚举出的主屏刷新率并先验证候选模式。当前 HID 支持四区 RGB 静态颜色和 Spectrum 亮度，固件风扇曲线以只读数据提供。

Agent 接收 Windows 的电源与显示变化通知，并在可用时订阅 Lenovo WMI 热模式事件。唤醒和检测到外部模式切换后会重新读取设备状态。

## 验证

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
