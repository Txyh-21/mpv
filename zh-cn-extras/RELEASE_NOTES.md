### 本次更新内容
- **用 Rust 重构并统一全部 Windows 原生辅助工具为单一 `mpv-helper.exe`（仅 568 KB，零额外 DLL 依赖）**：
  - **彻底告别 PowerShell 更新脚本**：将原 `mpv-updater-gui.c` 与 `mpv-updater.ps1` 合并进原生 Rust 更新器，支持在更新窗口内直接展示实时下载进度条、HTTP Range 断点续传、SHA-256 完整性校验、保留个人配置的 ZIP 安全解压替换（支持自替换热更新与旧文件清理）及自动重启 `mpv.exe`，不再弹出 PowerShell 窗口。
  - **AI 字幕翻译与 OpenCC 引擎内存安全重写**：使用 `serde_json` + Rust 原生 UTF-8 + RAII 句柄全面重写字幕解析（SRT/ASS/VTT、UTF-8/UTF-16）、OpenCC 简繁最大前向匹配、OpenAI SSE 流式翻译与原生 Win11 Fluent 设置窗，消除手写 JSON 截断与 GDI/句柄泄漏风险。
  - **统一打开文件/文件夹对话框**：将 Vista+ `IFileOpenDialog`（含兼容回退）一并整合为 `mpv-helper.exe dialog` 子命令，在线升级时自动清理旧版 `mpv-updater.ps1`、`mpv-updater-gui.exe`、`mpv-open-dialog.exe`、`mpv-ai-sub.exe`。
- **代码审计去重、核心 C 差异精简与 CI 提速**：
  - 抽取 Lua 公共模块 `portable_config/script-modules/zh_common.lua`，将 `modernz_persist.lua` 合并入 `video_prefs.lua`，精简 `select.lua`、`console.lua`、`zh_sub_select.lua`、`w32_common.c`、`sub_export.c`、`command.c`、`configfiles.c`。
  - CI 构建跳过未打包的 `libmpv` 与单元测试编译，并新增 Rust `cargo` 缓存。
