<p align="center">
  <img src="assets/icon.png" width="128" height="128" alt="jbgit logo" />
</p>

<h1 align="center">jbgit</h1>

<p align="center">
  <strong>JetBrains 风格的终端 Git 客户端</strong>
  <br />
  <strong>简体中文</strong> · <a href="README.en.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/superMC5657/jbgit/releases/latest">
    <img src="https://img.shields.io/badge/macOS-arm64-007EC6" alt="下载 macOS arm64 版" />
  </a>
  <a href="https://github.com/superMC5657/jbgit/releases/latest">
    <img src="https://img.shields.io/badge/Windows-x86__64-007EC6" alt="下载 Windows x86_64 版" />
  </a>
  <a href="https://github.com/superMC5657/jbgit/releases/latest">
    <img src="https://img.shields.io/badge/Linux-x86__64-007EC6" alt="下载 Linux x86_64 版" />
  </a>
  <br />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-Apache_2.0-2E8B57" alt="Apache 2.0 开源协议" />
  </a>
  <a href="https://discord.gg/PbVTCtCtPe">
    <img src="https://img.shields.io/badge/Discord-join-5865F2?logo=discord&amp;logoColor=white" alt="加入 Discord 社区" />
  </a>
  <a href="https://linux.do/">
    <img src="https://img.shields.io/badge/LINUX-DO-FFB003?labelColor=1C1C1E" alt="访问 LINUX DO 社区" />
  </a>
</p>

用键盘或鼠标浏览分支和提交图谱、对比文件差异、逐行暂存修改，也可以在终端里完成合并、变基和冲突处理。

[安装与启动](#安装与启动) · [暂存与提交](#暂存与提交) · [操作与配置手册](docs/manual.md)

[![历史日志中的分支树、提交图谱与代码差异](assets/windows-terminal-log.png)](assets/windows-terminal-log.png)

## 安装与启动

从 [GitHub Releases](https://github.com/superMC5657/jbgit/releases) 下载适合你系统的版本，并确保终端能运行 `git`。

<details>
<summary>从源码安装（需要 Rust 1.91 或更高版本）</summary>

```bash
git clone https://github.com/superMC5657/jbgit.git
cd jbgit
cargo install --locked --path crates/jbgit-tui
```

</details>

在仓库目录运行 `jbgit`，或用 `jbgit /path/to/repo` 打开指定仓库。

界面默认跟随系统，中文环境显示简体中文，其他环境显示英文。要固定语言，在 `jbgit.toml` 的 `[general]` 下设置 `language = "zh-CN"` 或 `language = "en-US"`。

| 默认键位 | 操作 |
| --- | --- |
| `1` / `2` / `3` / `4` | 切换提交、历史日志、贮藏箱、控制台 |
| `Tab` / `Shift+Tab` | 在当前视图的面板间前进或后退 |
| `.` 或右键 | 查看当前提交、分支或文件能执行的操作 |
| `?` | 搜索命令或快捷键，按 `Enter` 执行选中的命令 |
| `B` / `O` / `W` | 搜索分支、切换仓库、管理 Worktree |
| `Esc` / `q` | 逐级返回、在主工作区退出 |

## 浏览历史与比较版本

按 `2` 打开历史日志，用 `←` / `→` 切换面板。

- **查找提交** · 按 `/` 搜索提交说明或哈希，也可以按分支、作者、日期和路径筛选。
- **追溯文件** · 在变更列表选中文件，按 `Enter` 查看差异、`h` 查看文件历史、`b` 查看逐行注解。
- **比较提交** · 用 `Space` 标记两个提交，按 `Ctrl+D` 查看差异，按 `x` 交换比较方向。

## 暂存与提交

[![提交工作台中的暂存列表、提交说明与代码差异](assets/windows-terminal-commit.png)](assets/windows-terminal-commit.png)

1. 按 `1` 打开提交工作台。选中文件，按 `Space` 暂存或取消暂存。
2. 只想提交几行时，按 `Enter` 查看差异，按 `v` 开始选行，再按 `Space` 暂存选中的修改。
3. 按 `c` 写提交说明，按 `Ctrl+S` 提交。要在提交后打开推送对话框，改按 `Ctrl+P`。

## 分支与同步

按 `B` 输入分支名，按 `Enter` 选择检出、对比、合并或变基。用 `F` 获取远端更新、`L` 拉取、`P` 预览待推送的提交。遇到合并冲突时，按 `C` 打开解决工具。

## 配置与升级

首次打开界面时，jbgit 会自动生成主配置、主题和快捷键预设。升级后再次打开即可补齐全局配置缺失的配置项，修改前会备份为 `.bak`。独立的 `JBGIT_CONFIG_DIR` 中未设置的字段始终继承下层配置。模板说明统一使用中文，翻译或删除说明不影响升级。详见[配置文件生成与升级](docs/manual.md#1-配置文件生成与升级)。

```bash
jbgit --update --check  # 检查新版本
jbgit --update          # 更新到最新版本
```

图标显示不全时，按 `F12` 切换到 Unicode。更换主题、切换 Vim 或 JetBrains 键位、设置自定义快捷键，详见[操作与配置手册](docs/manual.md)。

## 许可证

[Apache License 2.0](LICENSE)
