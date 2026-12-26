### 本次更新内容
- **大规模代码审计、去重合并与死代码清理**：
  - **C 原生助手公共化**：抽取共享 Win32 头文件 `win32_common.h`（高 DPI、圆角窗口、所有者居中、现代圆角按钮自绘、UTF-8/UTF-16 转换、系统代理检测、WinHTTP TLS 与隐藏进程调用），统一合并 `mpv-open-dialog.c`、`mpv-updater-gui.c`、`mpv-ai-sub.c` 的重复实现，并修复 4 处潜在缺陷（`mpv-ai-sub.c` 中带 `}` 的字幕轨名 JSON 截断与 GDI 背景画刷泄漏、`mpv-updater-gui.c` 临界区未释放、`zh_sub_select.lua` 补全 `pgssub`/`vobsub` 位图字幕识别）。
  - **Lua 脚本公共化与脚本合并**：新增共享模块 `portable_config/script-modules/zh_common.lua`，将 `modernz_persist.lua` 合并进 `video_prefs.lua`（并自动在在线升级时清理旧脚本），彻底移除 `open_dialog.lua`、`updater.lua`、`mpv-updater.ps1` 中已废弃的 PowerShell/WPF/curl 回退代码，精简 `ai_sub_translate.lua`、`zh_sub_select.lua`、`select.lua` 与 `console.lua`。
  - **核心 C 差异与构建流优化**：合并 `w32_common.c` 双重 `moving` 标志为单一原子布尔，精简 `sub_export.c`、`command.c`、`configfiles.c` 重复逻辑；CI 构建在不破坏依赖缓存的前提下跳过无用的 `libmpv` 与单元测试编译以缩短构建耗时。
