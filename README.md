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
cargo run -p legion-cli -- --mock watch
```

## 验证

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
