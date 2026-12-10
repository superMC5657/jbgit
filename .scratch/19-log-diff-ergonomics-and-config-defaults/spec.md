# Spec 19 — Log/Diff 交互体验、宽字符渲染残留治理与默认视图配置化

- **编号**：`#19` (`19-log-diff-ergonomics-and-config-defaults`)
- **里程碑**：`M16`
- **日期**：`2026-12-11`
- **涉及 Crate**：`jbgit-tui`（主改）、`docs/manual.md`

---

## 1. 背景与问题陈述

本专题汇总并系统分析用户在实际使用 `[2 Log]` 与 Diff 预览工作流中暴露的三类问题与配置缺口：

1. **Track A — 提交图谱切换 commit 时变更文件树停留在目录节点导致 Diff 空白**
   - 在 `[2 Log]` 提交图谱上下切换 commit 时，右侧「变更文件」默认按目录分组（`group_by_dir = true`），但选中索引被硬重置为 `0`。
   - 当首个变更位于子目录内时，第 `0` 行为 `ChangeRowKind::Dir` 目录行而非文件行；此时 `selected_change()` 返回 `None`，即使用户已打开 Diff 预览（停靠在 Details / Right / Bottom 任意位置），差异预览也永远停留在空白提示页，必须手动按 `↓` 移到文件行才能看到内容。
   - 同类问题也存在于 `[3 Stash]`、`Reflog` 弹窗及切换按目录分组（`ToggleGroupByDir`）路径（对比之下，`[1 Commit]` 已在 Spec #15 Issue 02 通过 `first_file_row_idx()` 修复）。

2. **Track B — `Ctrl+B` 切换分支分栏后再切换变更文件，Diff 预览出现残留高亮（缩放窗口后消失）**
   - 用户反馈：`Ctrl+B` 切换左侧分支栏后再切换变更文件，Diff 预览区域会出现残留的高亮色块/字符；只要微调终端窗口大小，残留立即消失。用户同时希望明确「是否只有这一种操作会触发高亮残留」。
   - 经全链路源码与 `ratatui 0.30` / `ratatui-core 0.1.2` / `ratatui-widgets 0.3.2` 底层渲染差分算法审计，定位到 **3 层耦合根因**，并确认 **并非只有 `Ctrl+B` 会触发**——任何导致高亮宽字符（CJK / Emoji / 宽图标）横向奇偶偏移或跨分隔线截断的布局/滚动/视图切换均可能复现。

3. **Track C — Diff 停靠面板默认模式及全量视图默认项在 `jbgit.toml` 中的可配置性审计**
   - Diff 预览停靠模式（`DiffPreviewDock`: `Details` / `Right` / `Bottom`）虽然在 `[layout]` 中已有 `log_diff_right_ratio` / `log_diff_bottom_ratio` 比例配置，但默认停靠模式本身硬编码为 `DiffPreviewDock::Details`，且缺少是否在启动时默认展开 Diff 预览的开关。
   - 按用户要求对全仓所有运行期可切换视图/面板/工作台选项做了完整配置对账，梳理出「已可配置」与「当前硬编码、尚未暴露至 `jbgit.toml`」的全量矩阵（见第 4 节）。

---

## 2. 根因分析总览

### 2.1 Track A：变更文件树初始选中逻辑缺陷

| 位置 | 现状 | 问题 |
| :--- | :--- | :--- |
| `crates/jbgit-tui/src/log_view/workbench.rs:1779-1817` | 切换 commit（`desired != current_key`）时无条件执行 `self.details.changes.selected = 0`；仅在 `self.details.diff.zoomed == true`（`:1812-1817`）时才自动跳至首个文件 | 普通展开/右侧停靠/底部停靠模式下永远落在第 `0` 行（目录行），Diff 预览为空白；且缓存未命中时 `CommitChangesBundle` 需等 `DETAILS_DEBOUNCE`（30 ms）与异步 `CommitDetailsLoaded` 返回后才可用，仅在切换瞬间查缓存无法覆盖冷缓存提交 |
| `crates/jbgit-tui/src/log_view/workbench.rs:359, 1516, 1525` | `sync_affected_filter`、`ToggleGroupByDir`、`ConfirmLoadManyChanges` 直接将 `selected = 0` | 切换分组或大变更确认加载后同样回到目录行 |
| `crates/jbgit-tui/src/stash_view.rs:120, 129, 145, 243` | Stash 切换条目或切换分组时重置 `selected = 0` | 与 `[2 Log]` 相同空白预览体验 |
| `crates/jbgit-tui/src/log_view/reflog.rs:136` + `app/dispatch.rs:3172` | Reflog 切换条目重置 `selected = 0` | 同上 |
| `crates/jbgit-tui/src/app/events.rs:413-416` | `CommitDetailsLoaded` 对 Reflog 用 `bundle.changes.len()` 而非 `change_rows().len()` 夹紧 `rf.changes.selected` | 分组模式下 `change_rows().len() > bundle.changes.len()`，存在错误夹紧缺陷 |

**核心约束**：
- **缓存命中与异步加载一致**：需要支持同步命中缓存立即落到首文件，以及异步 `CommitDetailsLoaded` 到达后再自动落到首文件。
- **尊重显式用户目录导航**：当用户手动按 `↑`/`↓` 或鼠标点击选中某个目录行（用于 `←` 折叠、`h` 查看目录历史或 `.` 打开目录右键菜单）时，后续 `reconcile_requests` 不得强行把光标拉离目录。
- **尊重显式目标路径**：`Compare with Local` 等通过 `pending_select_path` 指定定位文件的场景优先级高于「自动选首文件」。

### 2.2 Track B：Diff 预览高亮残留与终端缓冲差分失步

关键推论：
- `Ctrl+B`（`Action::ToggleBranchesPane`，`log_view/workbench.rs:775-784`）**不修改任何 Diff / 语法高亮 / 词级差异 / 搜索状态**，仅切换左侧分支栏可见性并改变右侧面板的水平起始列 `x` 与宽度 `width`。
- 调整终端窗口大小（`Event::Resize`）同样**不修改任何 Diff 状态**，唯一额外动作是 `Terminal::autoresize()` → `backend.clear()`（发送 `\x1b[2J`）并清空 Ratatui 双缓冲，触发 100% 重绘。
- 由此可确认：**残留高亮的本质是 Ratatui 前后帧 `BufferDiff` 输出与终端真实屏幕状态失步**，叠加行背景着色未铺满整行的缺陷。

具体定位到 **3 个叠加缺陷**：

1. **缺陷 B1 — `diff_view.rs` 行级背景样式错挂在 `Line` 而非 `Paragraph`**
   - 位置：`crates/jbgit-tui/src/views/log_details/diff_view.rs:923, 951, 1065, 1090`（`DiffRow::Header` 与 `DiffRow::Unified`）。
   - 对比：`views/commit_diff.rs:443, 520, 721` 正确地使用 `Paragraph::new(...).style(base)`；而 `diff_view.rs` 写成 `Paragraph::new(Line::from(...).style(base))`。
   - 在 `ratatui-widgets 0.3.2`（`paragraph.rs:411, 424, 461-474`）中，`Paragraph::render` 先执行 `buf.set_style(text_area, self.style)`（此处为 `Style::default()` 空操作），随后 `render_line` 仅在 `[0, line_width)` 写入字符且遇到宽度为 2 的宽字符时直接 `x += 2` 跳过尾部单元格 `(x + 1, y)`。
   - 后果：(a) Log / Stash / FileHistory / Reflog / Push / Annotate 的 Unified Diff 增删行及 Header 行背景无法铺满整行；(b) 带背景高亮（`diff_add_bg` / `diff_del_bg` / `diff_add_word_bg` / `diff_del_word_bg` / `search_style`）的宽字符（中文/Emoji）在终端上实际占据 `x` 和 `x + 1` 两列，但 Ratatui `Buffer` 中的 `(x + 1, y)` 仍记录为 `(' ', bg = bg_canvas)`！
   - 另：`DiffRow::Split` 中间分隔符 `"│"`（`diff_view.rs:986, 1161` 及 `commit_diff.rs:596, 795`）未显式设置 `.bg(theme.bg_canvas)`。

2. **缺陷 B2 — `ratatui-core 0.1.2` `BufferDiff` 宽字符重叠跳过缺陷（核心跨场景根因）**
   - 位置：`ratatui-core-0.1.2/src/buffer/diff.rs:149-192`（`BufferDiff::next`）。
   - 源码执行顺序：
     ```rust
     // 先判断当前帧宽字符并跳过尾部列：
     } else if cell_width > 1 {
         self.pos += cell_width.saturating_sub(1);
     // 再判断上一帧宽字符：
     } else if previous_width > cell_width {
         ...
     }
     ```
   - **复现机制**：
     - 第 1 帧在 `(x, y)` 绘制了带高亮背景 `bg_1` 的 2 列宽字符（终端把 `x` 与 `x + 1` 均染成 `bg_1`，而 `prev[x + 1]` 保持空格 + `bg_canvas` 或 `base.bg`）。
     - 第 2 帧由于布局横向平移（如 `Ctrl+B` 使右侧 Diff 起始列移动奇数格）或切换变更文件/滚动，在 `(x - 1, y)` 出现了一个 2 列宽字符：
       1. `pos = x - 1`：`BufferDiff` 输出 `(x - 1, y)`（`cell_width = 2`），然后 `self.pos += 1`，直接跳到 `x + 1`，**完全跳过了 `x`**（从未检查 `prev[x]` 的 `previous_width == 2`！）。
       2. `pos = x + 1`：对比 `next[x + 1]` 与 `prev[x + 1]`，两者均为 `(' ', bg_canvas)`（或同色 `base.bg`）→ 判定「未变化」而跳过！
       3. 结果：终端屏幕上的 `(x + 1, y)` **永久残留第 1 帧的高亮背景（甚至半个断裂宽字符）**，直到用户缩放窗口触发 `backend.clear()`。
   - **关键点**：即使修复了缺陷 B1，**词级高亮（`diff_add_word_bg` / `diff_del_word_bg`）与搜索高亮（`search_style`）的背景色仍不同于行底色 `base.bg`**，因此仅修 B1 无法根除 B2。必须借助 `ratatui-core 0.1.2` 已公开的 `Cell::set_diff_option(CellDiffOption::AlwaysUpdate)`（`cell.rs:241`，对应 `diff.rs:150` 无条件刷出）在帧末对重叠暴露的尾列进行显式强制刷新。

3. **缺陷 B3 — 分隔线切穿宽字符 & 布局/文件切换残留附属高亮状态**
   - `OneCellSplitter::render_divider`（`widgets/splitter.rs:377-384`）在 `(divider.x, y)` 写入 `'│'` 时未检查 `(divider.x - 1, y)` 是否为跨列宽字符（而模态浮层已有 `sanitize_overlay_edges`，`views/mod.rs:536`）。
   - 键盘触发结构性布局变化（`ToggleBranchesPane`、`DiffCycleDock`、`ToggleDiffPreview`、`ZoomDiff`、`AdjustSplitter`、`ResetSplitter`、`Resize`）未清空 `AppState.hover_target`，若光标停留在原按钮/分隔线上会残留 Hover 高亮直到鼠标移动。
   - 多处变更树重置路径（`log_view/workbench.rs:359, 1516, 1519, 1527, 1588`、`details_pane.rs:228`）只调用 `diff.scroll.reset()` 而非 `diff.reset_view_offsets()`，开启行内搜索时切换视图/文件可能残留旧 `search.matches` / `horiz_scroll`。

#### 除 `Ctrl+B` 外的其他触发场景清单

经分析，以下所有操作均可能触发同源的高亮残留（问题 **不仅限于** `Ctrl+B` + 切换文件）：
- **`Ctrl+B` 展开 / 收起分支栏**（直接平移右侧变更树与 Diff 预览起始列）
- **鼠标拖拽或键盘 `<`/`>` 调整任意分隔线**（`AdjustSplitter` / `ResetSplitter`）
- **循环切换 Diff 停靠位置 `p`**（`Details` ↔ `Right` ↔ `Bottom`）与 **缩放 Diff `z`**
- **切换 Diff 并排模式 `s`（Side-by-Side）或软换行 `w`（Soft Wrap）**
- **切换变更文件或上下切换提交**（新旧文件同位置出现错位 1 列的 CJK/宽字符词级高亮或搜索高亮）
- **Diff 水平滚动 `h`/`l` 或垂直滚动 `j`/`k` / 滚轮**（宽字符跨奇偶列滚动）
- **所有渲染 Diff 的视图**：`[2 Log]`、`[1 Commit]`、`[3 Stash]`、`FileHistory`、`Reflog`、`PushDialog`、`Annotate` 与三方冲突合并器

---

## 3. 设计方案概要

1. **Issue 01（Track A，P1）**：在共享会话 `ChangesTreeSession`（`diff_session.rs`）内沉降 `pending_select_first_file` 状态机与 `first_file_row_idx()` / `set_key()` / `try_select_first_file()` 方法，统一接入 `[2 Log]`、`[3 Stash]`、`Reflog`（同步修复 `app/events.rs:413-416` 夹紧缺陷），同时保障显式目录选中与 `pending_select_path` 不被覆盖。
2. **Issue 02（Track B，P1）**：三层协同根治——(1) 修复 `diff_view.rs` `Paragraph::style` 铺满整行与 Split `"│"` 背景色；(2) 在 `render_app` 末端新增全局 `sanitize_wide_cells_for_diff` 后处理通道（利用 `prev_wide_cells` + `CellDiffOption::AlwaysUpdate` 彻底封堵 `ratatui-core` `BufferDiff` 宽字符重叠跳过 Bug 及分隔线切穿宽字符）；(3) 清理结构性布局切换时的 `hover_target` 并统一 `diff.reset_view_offsets()`；(4) 补齐确定性 `BufferDiff` 虚拟终端回归测试。
3. **Issue 03（Track C 核心，P2）**：在 `jbgit.toml` 新增直接诉求的 `[log].diff_dock`（`"details"` / `"right"` / `"bottom"`）与强关联默认项 `[log].diff_preview`、`[log].branches_pane`、`[log].group_changes_by_dir`、`[diff].side_by_side`，统一全视图初始配置透传（含修复 `Reflog` / `PushDialog` 未继承 `side_by_side` 的差异）。
4. **Issue 04（Track C 全量补齐，P3）**：基于第 4 节全量配置审计矩阵，补齐 `[log]`（10 项图谱/列/高亮/排序/日期默认项）、`[commit]`（5 项提交工作台默认项）、`[annotate]`（4 项 Blame 展示默认项）与 `[layout]`（3 项 Reflog 弹窗分割比例），使全仓所有运行期持久化视图模式均可通过 `jbgit.toml` 配置默认值。

---

## 4. `jbgit.toml` 全量运行期默认模式配置审计矩阵

以下审计基于 `crates/jbgit-tui/src/config/defaults/jbgit.default.toml`、`jbgit_config.rs`、`app/state.rs` 及各 Workbench/Modal 源码核对完成：

### 4.1 已在 `jbgit.toml` 可配置的默认项

| Section | 已配置字段 | 说明 |
| :--- | :--- | :--- |
| `[general]` | `language`, `default_tab`, `flavor` | 界面语言、默认启动 Tab（`commit`/`log`/`stash`/`console`）、主题 Flavor |
| `[git]` | `executable` | Git 可执行路径 |
| `[commit]` | `warn_crlf` | CRLF 换行告警 |
| `[keymap]` | `preset`, `footer_max_lines`, `tree_speed_search` | 键位预设、底栏提示行数、树快捷搜索 |
| `[graph]` | `backend`, `glyph_mode`, `compact_refs` | 图谱渲染后端、字形集、紧凑引用 |
| `[log]` | `show_only_affected_changes`, `highlight_my_commits`, `highlight_cherry_picked`, `show_author_column`, `show_date_column`, `align_labels_right`, `linear_bek` | Log 已暴露的 7 项默认开关 |
| `[diff]` | `syntax_highlight`, `tab_size`, `context_lines`, `whitespace`, `soft_wrap` | Diff 语法高亮、Tab 宽度、上下文行数、空白模式、软换行 |
| `[annotate]` | `ignore_whitespace`, `detect_moves`, `prefer_commit_date`, `gutter_width` | Annotate Blame 算法参数与槽宽 |
| `[push]` | `protected_branches` | 受保护分支列表 |
| `[worktree]` | `default_parent`, `setup_command` | Worktree 默认父目录与初始化脚本 |
| `[update]` | `mode`, `save_changes`, `update_other_branches` | Update Project 默认策略 |
| `[layout]` | `log_ratio`, `log_details_ratio`, `log_diff_right_ratio`, `log_diff_bottom_ratio`, `commit_ratio`, `commit_left_ratio`, `stash_ratio`, `stash_preview_ratio`, `console_ratio`, `file_history_ratio`, `file_history_vertical_ratio` | 11 项工作台/弹窗分隔线比例 |
| `[performance]` | `large_index_entries`, `worktree_renames`, `recurse_untracked_dirs`, `load_commit_bodies` | 大仓库与性能阈值策略 |

### 4.2 当前硬编码、尚未在 `jbgit.toml` 可配置的运行期模式（审计缺口）

| 归属 Issue | Section & 建议键名 | 建议可选值与默认值 | 当前代码硬编码位置 | 说明 |
| :---: | :--- | :--- | :--- | :--- |
| **03 (P2)** | `[log].diff_dock` | `"details"` (默认) \| `"right"` \| `"bottom"` | `log_view/details_pane.rs:95` (`DiffPreviewDock::Details`) | **用户直接诉求**：Log Diff 预览默认停靠模式 |
| **03 (P2)** | `[log].diff_preview` | `false` (默认) \| `true` | `log_view/details_pane.rs:93` (`show_diff: false`) | 启动时是否默认展开 Diff 预览（搭配 `right`/`bottom` 停靠开箱即用） |
| **03 (P2)** | `[log].branches_pane` | `"auto"` (默认) \| `"expanded"` \| `"collapsed"` | `log_view/branches_pane.rs:42`（硬编码 `NARROW_WIDTH = 110` 自动折叠） | 左侧分支分栏启动默认展开策略 |
| **03 (P2)** | `[log].group_changes_by_dir` | `true` (默认) \| `false` | `diff_session.rs:342` (`group_by_dir: true`) | Log / Stash / Reflog 变更文件树默认是否按目录分组 |
| **03 (P2)** | `[diff].side_by_side` | `false` (默认) \| `true` | `diff_session.rs:64` (`side_by_side: false`) | 全局 Diff 默认统一视图或并排视图（含 Log/Commit/Stash/FileHistory/Reflog/Push/Annotate） |
| **04 (P3)** | `[log].show_tag_names` | `true` (默认) \| `false` | `log_view/presentation.rs:44` | Log 提交行是否默认显示 Tag 名称 |
| **04 (P3)** | `[log].show_long_edges` | `false` (默认) \| `true` | `log_view/presentation.rs:45` | 图谱是否默认展示长虚线边 |
| **04 (P3)** | `[log].sort_type` | `"intellisort"` (默认) \| `"topo"` | `log_view/presentation.rs:46` (`GraphSortType::IntelliSort`) | 提交图谱默认拓扑排序方式 |
| **04 (P3)** | `[log].first_parent_only` | `false` (默认) \| `true` | `log_view/presentation.rs:47` | 是否默认仅跟随第一父提交 |
| **04 (P3)** | `[log].highlight_current_branch` | `true` (默认) \| `false` | `log_view/presentation.rs:49` | 是否默认高亮当前分支提交 |
| **04 (P3)** | `[log].highlight_merges` | `true` (默认) \| `false` | `log_view/presentation.rs:51` | 是否默认对 Merge 提交弱化/区分高亮 |
| **04 (P3)** | `[log].show_hash_column` | `false` (默认) \| `true` | `log_view/presentation.rs:54` | 是否默认显示 Commit Hash 列 |
| **04 (P3)** | `[log].show_signature_column` | `false` (默认) \| `true` | `log_view/presentation.rs:55` | 是否默认显示 GPG 签名状态列 |
| **04 (P3)** | `[log].relative_dates` | `true` (默认) \| `false` | `log_view/presentation.rs:56` | 日期列默认相对时间或绝对时间 |
| **04 (P3)** | `[log].use_author_date` | `false` (默认) \| `true` | `log_view/presentation.rs:57` | 日期列默认 Commit Date 或 Author Date |
| **04 (P3)** | `[commit].group_by_dir` | `true` (默认) \| `false` | `stage_view/workbench.rs:85` | `[1 Commit]` 变更树默认是否按目录分组 |
| **04 (P3)** | `[commit].show_ignored` | `false` (默认) \| `true` | `stage_view/workbench.rs:84` | `[1 Commit]` 是否默认展示 Ignored 分组 |
| **04 (P3)** | `[commit].signoff` | `false` (默认) \| `true` | `stage_view/workbench.rs:92` | 默认是否勾选 `Signed-off-by` |
| **04 (P3)** | `[commit].run_hooks` | `true` (默认) \| `false` | `stage_view/workbench.rs:93` | 提交时默认是否执行 Git Hooks |
| **04 (P3)** | `[commit].gpg_sign` | `"auto"` (默认) \| `"sign"` \| `"no-sign"` | `stage_view/workbench.rs:94` (`CommitGpgSignMode::Auto`) | 提交默认 GPG 签名模式 |
| **04 (P3)** | `[annotate].color_mode` | `"age"` (默认) \| `"author"` \| `"none"` | `log_view/annotate.rs:73` (`AnnotateColorMode::Age`) | Annotate Blame 槽默认着色维度 |
| **04 (P3)** | `[annotate].show_hash` | `true` (默认) \| `false` | `log_view/annotate.rs:74` | Annotate 默认显示 Commit Hash |
| **04 (P3)** | `[annotate].show_author` | `true` (默认) \| `false` | `log_view/annotate.rs:75` | Annotate 默认显示作者 |
| **04 (P3)** | `[annotate].show_date` | `true` (默认) \| `false` | `log_view/annotate.rs:76` | Annotate 默认显示日期 |
| **04 (P3)** | `[layout].reflog_ratio` / `reflog_vertical_ratio` / `reflog_right_ratio` | `0.38` / `0.55` / `0.42`（与 `SplitterState` 默认一致） | `widgets/splitter.rs`（Reflog 分隔线未接 `[layout]`） | Reflog 弹窗三处分隔线默认比例 |

> **排除项（不应做成静态配置）**：一次性危险/会话态开关（如 `Amend`、`Push --force`、`Push --no-verify`、临时筛选词、一次性 `ZoomDiff` 全屏态）有意不放入 `jbgit.toml`，避免误操作。

---

## 5. 原子工单拆解与执行顺序

| 编号 | 工单文件 | 优先级 | 状态 | 依赖 | 摘要 |
| :---: | :--- | :---: | :---: | :---: | :--- |
| `01` | [`issues/01-changes-tree-auto-select-first-file.md`](./issues/01-changes-tree-auto-select-first-file.md) | **P1** | `resolved` | 无 | `ChangesTreeSession` 切换提交/Stash/Reflog 自动选中首条文件行（覆盖冷热缓存），保留用户显式目录选中，修复 Reflog 夹紧 Bug |
| `02` | [`issues/02-diff-preview-residual-highlight-and-wide-cell-diff-fix.md`](./issues/02-diff-preview-residual-highlight-and-wide-cell-diff-fix.md) | **P1** | `resolved` | 无 | 修复 `diff_view.rs` 整行背景、`ratatui-core` `BufferDiff` 宽字符重叠残留、分隔线切宽字符及布局切换 Hover/搜索偏移残留 |
| `03` | [`issues/03-jbgit-toml-dock-mode-and-core-view-defaults.md`](./issues/03-jbgit-toml-dock-mode-and-core-view-defaults.md) | **P2** | `resolved` | 无 | `jbgit.toml` 支持 `[log].diff_dock`、`diff_preview`、`branches_pane`、`group_changes_by_dir` 与 `[diff].side_by_side` 全局透传 |
| `04` | [`issues/04-jbgit-toml-extended-log-commit-annotate-defaults.md`](./issues/04-jbgit-toml-extended-log-commit-annotate-defaults.md) | **P3** | `resolved` | `03` | 补齐全量审计发现的 `[log]`、`[commit]`、`[annotate]` 与 `[layout]` Reflog 默认模式配置 |

**推荐并行策略**：`01`、`02`、`03` 相互独立，可并行或按 `01 → 02 → 03 → 04` 顺序推进；`04` 应在 `03` 落地后基于同一套 config/overlay/tests 模式扩充，避免 `jbgit_config.rs` 与 `jbgit.default.toml` 合并冲突。

---

## 6. 验收门槛

- `cargo test --workspace` 全量通过，`cargo clippy --workspace --all-targets -- -D warnings` 零警告。
- 向后兼容：不修改现有用户的 `jbgit.toml` 时，所有新增配置项均保持与当前运行期完全一致的默认值，不引入任何破坏性行为变更。
- 回归覆盖：
  - Issue `01` 覆盖冷缓存异步加载、热缓存切换、全目录嵌套、手动选目录不被回拉、切换目录分组、Reflog 夹紧等自动化测试。
  - Issue `02` 覆盖确定性 `BufferDiff` 虚拟终端模拟测试（验证旧实现必然产生终端残影，修复后跨 `Ctrl+B`/分隔线平移/切换文件/词级高亮/搜索高亮/软换行/并排视图零残影）。
  - Issue `03` & `04` 覆盖四层 TOML 合并（default → global → repo → CLI override）、非法枚举值报错回退与启动初始状态断言，并同步更新 `docs/manual.md`。
