### 本次更新内容（v2.0.0）
- **架构升级：原生 Rust 统一辅助工具 `mpv-helper.exe`（约 630 KB，零额外 DLL 依赖）**
  - **彻底移除 PowerShell 更新脚本**：原 `mpv-updater-gui.exe` 与 `mpv-updater.ps1` 合并为原生 Rust 更新器，支持在更新窗口内直接显示实时下载进度条、HTTP Range 断点续传（含 3 次自动重试与断流校验）、SHA-256 完整性校验、保留个人配置的热替换自更新与自动重启 `mpv.exe`，不再弹出 PowerShell 窗口。
  - **AI 字幕翻译与 OpenCC 引擎内存安全重写**：使用 `serde_json` + Rust 原生 UTF-8 + RAII 句柄重写字幕解析（SRT/ASS/VTT、UTF-8/UTF-16）、OpenCC 简繁最大前向匹配、OpenAI SSE 流式翻译与原生 Win11 Fluent 设置窗，修复含 `null` 配置覆盖、含 `"Dialogue:"` 的 SRT 误判、SSE 末尾截断与多字节回复截断等问题。
  - **统一文件 / 文件夹选择对话框**：原 `mpv-open-dialog.exe` 整合为 `mpv-helper.exe dialog` 子命令；从旧版升级时自动清理 `mpv-updater.ps1`、`mpv-updater-gui.exe`、`mpv-open-dialog.exe` 与 `mpv-ai-sub.exe`。
- **网络与安全加固**：系统 SOCKS 代理改用 `socks5h://` 防止本地 DNS 污染，移除命令行字符串拼接，安装前预检目录写入权限并核验目标进程为 `mpv.exe`。
- **代码精简与构建提速**：抽取 Lua 公共模块 `zh_common.lua`，将 `modernz_persist.lua` 合并至 `video_prefs.lua`，精简核心 C 差异与冗余代码，CI 跳过未打包的 `libmpv` 并加入 Rust 单元测试与纯系统 DLL 导入校验。
