<p align="center">
  <img src="assets/icon.png" width="128" height="128" alt="jbgit logo" />
</p>

<h1 align="center">jbgit</h1>

<p align="center">
  <strong>JetBrains 风格的高性能现代终端 Git 客户端</strong>
  <br />
  <em>A modern, high-performance JetBrains-style Terminal Git Client written in Rust</em>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024_Edition-orange?logo=rust" alt="Rust 2024" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue.svg" alt="License" /></a>
  <img src="https://img.shields.io/badge/Architecture-Async_Tokio_%2B_libgit2-blueviolet" alt="Architecture" />
  <img src="https://img.shields.io/badge/UI-Ratatui_%2B_Crossterm-green" alt="UI" />
</p>

---

## 📖 简介 (Introduction)

**jbgit** 是一款深度致敬 IntelliJ IDEA / JetBrains 系列 IDE 版本控制体验的终端 Git 客户端。

在享受终端轻量、跨平台与极速响应的同时，jbgit 将 JetBrains 经典的 **VCS Log 三屏拓扑图谱**、**双栏暂存工作台**、**行级局部暂存**、**分支快速速查浮窗 (`B`)** 以及**冲突三方合并工作流**完整复刻至终端之中。项目采用 Rust 编写，结合 `libgit2` 异步线程池与原生 Git CLI 混合执行引擎，在 50,000+ 提交的超大仓库中依然能够提供丝滑流畅的虚拟化滚动与毫秒级交互。

---

## ✨ 核心特性 (Key Features)

### 1. 🌳 JetBrains 风格 VCS Log (提交历史图谱)
- **拓扑排序与 BEK 算法**：采用永久图 (Permanent Graph) 与 DFS 拓扑排序 + BEK (Branch-Earliest-Known) 排序算法，保持主分支平直延伸，生成优雅的非交叉连接线。
- **Darcula 经典配色与主题系统**：内置 JetBrains 原生 Darcula 14 色调色板、Catppuccin Mocha 以及 Gruvbox Dark 风格。
- **Ref Pill 徽标胶囊**：HEAD、本地分支、远程分支及 Tag 采用圆角胶囊与语义分色高亮，支持自适应折叠与 CJK 宽字符精准对齐。
- **双图谱渲染后端**：
  - **Cell 字符模式**：针对标准终端的 Unicode/ASCII 单宽字符光栅化。
  - **Vector 像素矢量模式**（基于 `tiny-skia`）：支持 Kitty / Sixel / iTerm2 图像协议，呈现抗锯齿的平滑彩色矢量导轨与节点。
- **三屏联动工作台**：
  - 左侧：**分支树 (Branches Dashboard)**（按目录层级折叠、收藏置顶、ahead/behind 计数）。
  - 中间：**提交图谱与筛选条 (VCS Log Table & Filter Bar)**。
  - 右侧：**提交详情与变更文件 Diff 联动 (Commit Changes Details & Diff)**。
- **多维复合筛选**：支持提交文本/哈希搜索（可切换 `[.*]` 正则 `<Alt-r>` 与 `[Cc]` 大小写敏感 `<Alt-c>`），以及按 **Branch / User / Date / Paths** 四个可点击筛选芯片打开编辑器进行组合过滤。

### 2. ⚡ Commit 暂存工作台与行级局部暂存
- **双栏工作台**：左侧展示变更文件树（支持按目录层级折叠或扁平列表切换），右侧实时呈现文件差异（Diff）。
- **创新三态文档行追踪器 (Three-Doc Line Tracker)**：
  - 支持文件级别、Hunk 差异块级别、以及**逐行 (Line-level)** 的暂存 (Stage) 与取消暂存 (Unstage)。
  - 自动保留无尾部换行符 (`\No newline at end of file`) 及可执行权限位状态。
- **提交编辑器**：
  - 支持普通提交与追加至上一提交 (`Amend`)。
  - 具备提交前检查（Unborn 初始状态、空提交防护、Hook 失败保留草稿等）。

### 3. 🌿 分支管理与全局速查浮窗 (Branches Popup)
- **类似 IDEA 的全局浮窗**：按 `B` 随处唤出分支速查弹窗（`jetbrains` 预设另兼容 `<Ctrl-~>` / `` <Ctrl-`> ``），按 `<Esc>` 关闭。
- **Speed Search 模糊速查**：键盘直接打字即可秒级过滤目标分支。
- **丰富的分支操作**：
  - 检出 (Checkout)、新建分支、重命名 (`<F2>`)、删除分支 (`<Del>`)、星标收藏置顶（在分支树按 `<Space>` 切换或通过分支菜单）。
  - 远程分支追踪与分支对比 (Compare with Current)。
- **高级 Git 交互与右键菜单**：
  - Rebase、Merge、Cherry-pick、Revert、Reset (Soft / Mixed / Hard)。
  - 交互式变基相关操作：修改提交信息 (Reword)、删除提交 (Drop)、压缩提交 (Squash)。
  - 变基/合并冲突检测横幅与交互式三方解决工具 (3-Way Conflict Resolver)。

### 4. 📦 Stash 贮藏箱与 Git Console 控制台
- **Stash 贮藏管理**：浏览所有贮藏快照，查看差异预览，一键执行 Apply、Pop、Drop 或检出为新分支 (Unstash as Branch)。
- **Git Console 控制台**：完全透明化展示底层执行的原生 Git CLI 命令与完整输出回放。

### 5. ⚙️ Yazi 风格配置体系与多语言国际化 (i18n)
- **多文件配置规范**：
  - `jbgit.toml`：通用设置、布局栏位比例、图谱渲染模式、主题与键位预设选择。
  - `themes/<flavor>.toml`：主题预设 (Flavors) 与 16 进制颜色微调。
  - `keymaps/<preset>.toml`：自定义快捷键映射、底部提示控制与连续按键序列。
- **4 级层级覆盖机制**：
  `JBGIT_CONFIG_DIR` 环境变量 > 仓库级 `.jbgit/` > 全局用户配置 > 内置默认值。
- **全量多语言支持**：原生内置简体中文 (`zh-CN`) 与英文 (`en-US`)，支持根据系统环境自动切换。

### 6. ⌨️ 三层零和弦默认键位与 27 作用域 TOML 键位系统
- **`default` 预设三层体系**：
  - **第 1 层 `[global]`**：大写单键 = 全局仓库级动作（`B` 分支浮窗、`F` Fetch、`L` Pull、`P` Push、`U` Update、`R` 刷新、`O` 切换仓库、`W` Worktree、`C` 解决冲突）。
  - **第 2 层主工作区面板**（`[log]`、`[log_changes]`、`[branch]`、`[commit]`、`[diff]`、`[stash]`、`[console]`）：仅小写单键（导航配对 `G` / `N` 除外），零多键和弦，不使用 `Ctrl+Shift`、`Alt+字母/数字/Enter` 等易被终端或系统拦截的组合。
  - **第 3 层低频操作**：统一收口至 `.` 上下文菜单、`p` 视图展示菜单与 `?` 命令面板（`Tools & Diagnostics`）。
- **27 个可改键作用域**：8 个主工作区作用域（`global`、`log`、`log_changes`、`commit`、`branch`、`diff`、`stash`、`console`）+ 19 个弹窗 / 输入 / 工具视图作用域（`notification`、`text_input`、`filter_bar`、`modal`、`file_history`、`annotate`、`reflog`、`tree_browser`、`apply_patch`、`conflict`、`branches_popup`、`branch_cleanup`、`worktrees`、`remotes`、`repo_switcher`、`push_dialog`、`dialog`、`rebase_todo`、`menu`）。任何快捷键只需编辑 TOML，底栏与弹窗提示自动同步；`run = "noop"` 可解绑按键并阻断向低优先级作用域回落，被解绑的工作区命令自动出现在 `?` 命令面板。
- **`jetbrains` / `vim` 预设**：在 `default` 之上叠加，并补回旧版 Alt / Ctrl+Alt 修饰键（`vim` 另恢复 `g g`、`g r`、`z c` / `z o` 等前缀和弦与 Which-Key 提示）。完整键位与 `run` 动作名见 [操作与配置手册](docs/manual.md)。

---

## 🏗️ 架构拓扑 (Architecture)

```text
jbgit/
├── Cargo.toml                  # Workspace 配置
├── crates/
│   ├── jbgit-core/             # 核心算法库：DAG 拓扑、Permanent Graph、BEK 排序、
│   │                           # 三态文档行追踪器、分支树模型、多维过滤器
│   ├── jbgit-engine/           # 混合 Git 引擎：libgit2 异步线程池 + 原生 Git CLI 执行器 +
│   │                           # notify 文件变动防抖监听与锁竞争自动重试
│   └── jbgit-tui/              # 终端用户界面：Ratatui + Crossterm、主题/字体光栅化、
│                               # 窗口拆分器 (Splitter)、Hit-Test 交互路由与多语言引擎
├── docs/
│   ├── manual.md               # 操作与配置手册（快捷键速查与 TOML 配置详解）
│   └── agents/                 # Agent 协作与工作流指引
└── .scratch/                   # 各里程碑功能规约 (Specs) 与 Issue 拆解
```

---

## 🚀 安装与构建 (Installation & Build)

### 编译前提
- **Rust 工具链**：Rust 2024 Edition (推荐 Rust 1.85+)
- **Git**：系统中已安装 `git` 命令行工具

### 1. 源码编译与安装
```bash
# 克隆仓库
git clone https://github.com/superMC5657/jbgit.git
cd jbgit

# 编译并在本地安装二进制
cargo install --path crates/jbgit-tui

# 验证安装
jbgit --help
```

### 2. 启用 Kitty / Sixel 矢量图后端 (可选)
如果希望在 Kitty、WezTerm 等现代终端中体验像素级平滑抗锯齿矢量图谱，可启用 `graphics-protocol` 特性（默认已启用）：
```bash
cargo build --release -p jbgit-tui --features graphics-protocol
```

---

## 💻 快速开始 (Quick Start)

```bash
# 在当前 Git 仓库中启动
jbgit

# 打开指定目录的 Git 仓库
jbgit /path/to/repo

# 在用户配置目录下生成默认配置文件（jbgit.toml / themes/*.toml / keymaps/*.toml）
jbgit --init-config

# 将新版模板新增字段及注释合并进现有全局配置（保留已有值与注释，修改前自动备份为 .bak）
jbgit --update-config

# 查看版本信息、自更新或命令行帮助
jbgit --version                        # 或 jbgit -V / jbgit version
jbgit --update                         # 检查并更新到最新 GitHub Release（--check 仅检查）
jbgit --help
```

> 启动后在任意界面按 `?` 即可打开可搜索的快捷键与命令面板，按 `.` 或右键可打开当前项的操作菜单。

---

## 📖 操作与配置手册 (Manual)

完整的**快捷键速查表**、**各视图交互说明**以及**配置文件详解**（4 级覆盖规则、主题配色、自定义按键映射等），请参阅：

- 👉 **[jbgit 操作与配置手册](docs/manual.md)**

---

## 📄 开源许可证 (License)

本项目遵循 **Apache License 2.0** 开源协议，详见 [LICENSE](LICENSE)。
