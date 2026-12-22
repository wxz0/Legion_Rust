# Security Policy

[简体中文](../../SECURITY.md) | **English**

Because `LegionAgent.exe` runs with **Administrator privileges** to access Lenovo WMI and power-management interfaces—and exposes a cross-privilege Named Pipe, a restricted Lua 5.4 plugin sandbox, and Ed25519 signature verification for updates and plugins—we take security seriously and appreciate responsible disclosure.

---

## 1. Supported Versions

Security updates are currently provided for the latest stable release line:

| Version | Supported |
| --- | --- |
| Latest `0.1.x` release (currently `v0.1.7`) | :white_check_mark: Yes |
| Older `0.1.x` releases | :x: Please upgrade to the latest release |

---

## 2. Reporting a Vulnerability

**Please do NOT report undisclosed security vulnerabilities through public GitHub Issues, Pull Requests, or Discussions.**

Instead, use GitHub's private reporting channel:

- **GitHub Private Vulnerability Reporting**: [Report a vulnerability](https://github.com/wxz0/Legion_Rust/security/advisories/new)

### What to Include

To help us triage and resolve the issue quickly, please include:

1. **Affected version and component** (e.g., `LegionAgent v0.1.7`, `legion-ipc`, `legion-plugin`, installer, or updater);
2. **Vulnerability class and impact** (e.g., local privilege escalation, Named Pipe ACL bypass, Lua sandbox escape, path traversal, signature verification bypass);
3. **Minimal reproduction steps or PoC** (preferably demonstrated under `--mock` or in an isolated environment);
4. **Suggested remediation**, if you have one.

### Response Expectations

- We aim to acknowledge new reports and begin initial triage within **72 hours**;
- Please coordinate public disclosure with the maintainers until a fix has been released;
- With your permission, we will gladly credit your discovery in the security advisory and release notes.

---

## 3. Security Model & Trust Boundaries

The following guarantees define Legion Rust's security boundaries. Any bypass of these controls is treated as a high-priority security vulnerability:

1. **Zero Custom Kernel Drivers**: No custom `.sys` drivers are shipped, minimizing kernel attack surface and avoiding HVCI/anti-cheat conflicts.
2. **Privilege Separation & Named Pipe DACL**:
   - Only `LegionAgent.exe` runs elevated; `LegionUI.exe` and `LegionCLI.exe` run unprivileged;
   - The local Named Pipe enforces an explicit DACL scoped to authorized clients in the current logon session, preventing cross-user or cross-session unauthorized control.
3. **Hardened Elevated Autostart Path Verification**:
   - The `\LegionRust\LegionAgent` scheduled task only permits binaries located in the verified installation directory recorded in `HKLM\SOFTWARE\LegionRust\Installation` after passing ACL, ownership, and reparse-point checks.
4. **Lua 5.4 Plugin Sandbox**:
   - Each Lua VM is capped at `1 MiB` memory with strict instruction budgets and a stripped standard library (no arbitrary filesystem, network, process, `os`, or `string.dump` access);
   - Game discovery plugins execute in standard-user context; file and registry reads are bounded by manifest allowlists and explicit user directory approvals with path-traversal and reparse-point protection;
   - Plugin upgrades that add new permissions, UI slots, or access scopes are automatically disabled until re-approved by the user.
5. **Separated Ed25519 Verification Keys**:
   - Application release verification (`LEGION_RELEASE_PUBLIC_KEY`) and official plugin verification (`LEGION_PLUGIN_PUBLIC_KEY`) use distinct Ed25519 key pairs;
   - Downloads from mirrors (Gitee, Cloudflare R2) still undergo full local Ed25519 signature and SHA-256 verification.

### Out of Scope

The following are generally not treated as security vulnerabilities (feel free to open a normal issue instead):
- Actions performed by processes that already possess local Administrator privileges;
- Behavior of unsigned custom Lua scripts explicitly sideloaded by a user after enabling "Allow unsigned local plugins" (note: an actual sandbox escape *is* in scope);
- Bugs inherent to Lenovo OEM BIOS / EC firmware (please report via the Hardware Support / Quirks issue template).
