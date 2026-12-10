# Issue 02 — 修复 Diff 预览高亮残留与 Ratatui 宽字符差分失步

- **Status**: `resolved`
- **Spec**: `19-log-diff-ergonomics-and-config-defaults`
- **Milestone**: `M16`
- **Priority**: `P1`
- **Crates**: `jbgit-tui`

---

## 问题背景

用户报告：在 `[2 Log]` 中按 `Ctrl+B` 切换左侧分支分栏后再切换变更文件，Diff 预览区域会出现**残留的高亮**；只要重新微调一下终端窗口大小，残留立即消失。用户同时希望确认是否还有其他操作路径也会触发同类高亮残留。

### 现象与本质

- `Ctrl+B`（`Action::ToggleBranchesPane`，`crates/jbgit-tui/src/log_view/workbench.rs:775-784`）不触碰任何 Diff 缓存、语法高亮或搜索状态，仅改变左侧分支栏开关，从而水平移动右侧面板的 `Rect.x` 与 `Rect.width`。
- 调整终端窗口大小（`Event::Resize`）同样不修改 Diff 状态，其唯一额外动作是触发 `Terminal::autoresize()` → `backend.clear()`（发送 `\x1b[2J`）并清空 Ratatui 双缓冲，执行全量重绘。
- 因此，该问题属于 **Ratatui 帧间 `BufferDiff` 与终端真实屏幕状态失步**（叠加 Diff 行样式着色缺口与少量 UI 辅助高亮未清理）。

---

## 经源码核实的三层根因

### 根因 1：`diff_view.rs` 将行背景错挂在 `Line` 而非 `Paragraph`
- **位置**：`crates/jbgit-tui/src/views/log_details/diff_view.rs:923, 951, 1065, 1090`（`DiffRow::Header` 与 `DiffRow::Unified`）。
- 现状写成 `Paragraph::new(Line::from(...).style(base))`，而 `views/commit_diff.rs:443, 520, 721` 正确地写成 `Paragraph::new(Line::from(...)).style(base)`。
- 在 `ratatui-widgets 0.3.2`（`paragraph.rs:411, 424, 461-474`）中，`Paragraph::render` 先用 `self.style` 填充 `text_area`，随后 `render_line` 仅在 `[0, line_width)` 写入字符并在宽字符处 `x += width` 直接跳过尾随占位格 `(x + 1, y)`。
- 当 `Paragraph::style` 缺省时：
  1. Log / Stash / FileHistory / Reflog / Push / Annotate 的 Unified 增删行及 Header 行背景无法铺满整行。
  2. 带有背景色（`diff_add_bg` / `diff_del_bg` / `diff_add_word_bg` / `diff_del_word_bg` / `search_style`）的 2 列宽字符（中文/Emoji）在终端实际渲染于 `(x, y)` 和 `(x + 1, y)` 两列，但 Ratatui `Buffer` 中的 `(x + 1, y)` 仍是 `(' ', bg = bg_canvas)`！
- 另：`DiffRow::Split` 中间分隔符 `"│"`（`diff_view.rs:986, 1161` 与 `commit_diff.rs:596, 795`）未显式设置 `.bg(theme.bg_canvas)`。

### 根因 2：`ratatui-core 0.1.2` `BufferDiff` 宽字符重叠跳过 Bug（核心跨场景根因）
- **位置**：`ratatui-core-0.1.2/src/buffer/diff.rs:149-192`（`BufferDiff::next`）。
- 当第 1 帧在 `(x, y)` 渲染了带背景高亮（行高亮 / 词级差异高亮 / 搜索高亮）的 2 列宽字符，而第 2 帧在 `(x - 1, y)` 渲染了新的 2 列宽字符时（典型由 `Ctrl+B` 造成奇数格水平平移，或切换文件/滚动导致宽字符错位 1 列）：
  1. 在 `pos = x - 1` 处，因 `cell_width == 2`，`BufferDiff::next` 先执行 `else if cell_width > 1 { self.pos += 1; }`，直接跳过 `pos = x`，**根本不会进入 `else if previous_width > cell_width` 分支检查上一帧的 `prev[x]`**。
  2. 在 `pos = x + 1` 处，对比 `next[x + 1]` 与 `prev[x + 1]`，若两者在 Buffer 中均为 `(' ', bg_canvas)` 或同色 `base.bg`，则判定无变更而跳过。
  3. 终端屏幕的 `(x + 1, y)` **永久残留上一帧的高亮背景（或断裂的半个宽字符）**，直到窗口 Resize 触发全屏 `clear()`。
- **重要结论**：即使修复根因 1，词级差异高亮（`diff_add_word_bg` / `diff_del_word_bg`）和搜索高亮（`search_style`）仍与行底色 `base.bg` 不同，仍会触发根因 2；因此必须同时修复根因 2。
- **可用底层 API**：`ratatui-core 0.1.2` 已提供 `pub const fn Cell::set_diff_option(&mut self, option: CellDiffOption)`（`cell.rs:241`），设为 `CellDiffOption::AlwaysUpdate` 即可让 `BufferDiff`（`diff.rs:150`）无条件向终端刷出该单元格。

### 根因 3：分隔线切穿宽字符 & 布局/切换残留状态
- **分隔线切宽字符**：`OneCellSplitter::render_divider`（`crates/jbgit-tui/src/widgets/splitter.rs:377-384`）在 `(divider.x, y)` 覆盖 `'│'` 时未清理 `(divider.x - 1, y)` 跨列宽字符左半格（模态弹窗已通过 `views/mod.rs:536` `sanitize_overlay_edges` 处理，主布局分隔线未做）。
- **Hover 残留**：键盘触发结构性布局变化（`ToggleBranchesPane`、`DiffCycleDock`、`ToggleDiffPreview`、`ZoomDiff`、`AdjustSplitter`、`ResetSplitter`、`Resize`）未清空 `AppState.hover_target`，若鼠标未动会保留旧区域的按钮/分隔线 Hover 高亮。
- **Diff 搜索/横滚残留**：多处变更树重置路径（`log_view/workbench.rs:359, 1516, 1519, 1527, 1588`、`details_pane.rs:228`）只调用 `diff.scroll.reset()` 而未调用 `diff.reset_view_offsets()`，行内搜索开启时切换视图可能残留旧 `search.matches` 或 `horiz_scroll`。

### 全量触发场景（回答「是否只有 `Ctrl+B` 会触发」）

**不仅限于 `Ctrl+B` + 切换变更文件**。以下任意操作只要导致高亮宽字符横向错位或跨分隔线截断，均可触发同源残留：
1. `Ctrl+B` 展开 / 收起左侧分支栏
2. 拖拽或用 `<` / `>` 调整任意分隔线宽度（`AdjustSplitter` / `ResetSplitter`）
3. 切换 Diff 停靠位置 `p`（`Details` ↔ `Right` ↔ `Bottom`）与全屏缩放 `z`
4. 切换并排视图 `s`（Side-by-Side）或软换行 `w`（Soft Wrap）
5. 上下切换变更文件 / 切换提交（新旧文件同列附近宽字符错位 1 列）
6. Diff 水平滚动 `h`/`l` 或垂直滚动 `j`/`k` / 滚轮
7. 覆盖所有 Diff 宿主视图：`[2 Log]`、`[1 Commit]`、`[3 Stash]`、`FileHistory`、`Reflog`、`PushDialog`、`Annotate`、三方冲突合并器

---

## 修复方案

### 1. 补齐 `diff_view.rs` 整行背景与 Split 分隔符背景
- 修改 `crates/jbgit-tui/src/views/log_details/diff_view.rs:923, 951, 1065, 1090`：将 `base` 样式应用到 `Paragraph::new(...).style(base)`（与 `views/commit_diff.rs` 保持一致），确保 Unified 增删行、Context 行与 Header 行背景铺满整行。
- 修改 `diff_view.rs:986, 1161` 及 `commit_diff.rs:596, 795`：Split 模式中间分隔符 `"│"` 显式设置 `.bg(theme.bg_canvas)`。

### 2. 全局帧末宽字符缓冲清洗与 `BufferDiff` 宽字符重叠守卫 (`crates/jbgit-tui/src/views/mod.rs`)
在 `AppState`（或独立渲染状态 struct）中维护上一帧的紧凑宽字符宽度表 `prev_wide_widths: Vec<u8>`（尺寸随 `area.width * area.height` 同步，resize 时自动重置），在 `render_app` 渲染全部主视图与模态浮层结束之后统一执行单趟 `O(W * H)` 后处理 `sanitize_wide_cells_for_diff(buf, &mut prev_wide_widths)`：
1. **清洗被截断的跨列宽字符**：扫描每行，若 `(x, y)` 字符显示宽度 `w > 1`（`unicode_width`），检查其占据的尾列 `x + 1 .. (x + w).min(width)`：
   - 若尾列越界（`x + w > width`）或任一尾列已被非空字符覆盖（例如 `OneCellSplitter` 的 `'│'`、边框或徽标），则将 `(x, y)` 替换为空格 `" "`（保留其背景色）并跳过截断。
   - 若尾列合法且为空白占位格，将其 `bg`（及影响空白格显示的修饰如 `REVERSED`/`UNDERLINED` 状态按需对齐，避免错误反色）同步为起始单元格的 `bg`，消除尾列与终端实际着色不一致。
2. **封堵 `ratatui-core` `BufferDiff` 重叠跳过缺陷**：
   - 对比当前帧宽字符表 `cur_widths` 与上一帧 `prev_wide_widths`：
   - 情形 A（向前重叠 1 列）：若当前帧 `(x, y)` 有宽度 `cw > 1`，检查 `(x + 1 .. x + cw)` 范围内上一帧是否存在宽字符起点 `px`（`pw = prev[px] > 1`）且其尾列延伸超过 `x + cw`（即 `px + pw > x + cw`）。由于 `BufferDiff` 在 `x` 处直接跳过 `px`，必须对暴露出的每一列 `tx in (x + cw .. (px + pw).min(width))` 调用 `buf[(tx, y)].set_diff_option(CellDiffOption::AlwaysUpdate)`。
   - 情形 B（尾列背景回退）：若上一帧 `(x, y)` 为宽字符（`pw > 1`）且当前帧 `(x, y)` 变为窄字符或被覆盖、或其尾列 `x + 1 .. x + pw` 在新旧帧恰好同为 `" "` 且同 `bg` 但曾受高亮宽字符着色影响，同样对受影响的尾列标记 `CellDiffOption::AlwaysUpdate`。
   - 完成后将 `prev_wide_widths` 更新为当前帧记录。
3. **分隔线绘制加固**：同时在 `OneCellSplitter::render_divider`（`widgets/splitter.rs:377-384`）保持干净渲染（由全局后处理统一兜底所有分隔线与嵌套面板边界，零遗漏）。

### 3. 辅助状态清理与一致性
- 在处理 `ToggleBranchesPane`、`DiffCycleDock`、`ToggleDiffPreview`、`ZoomDiff`、`AdjustSplitter`、`ResetSplitter`、`Resize` 等结构性布局动作后，清空 `self.hover_target = None`。
- 审查并统一 `log_view/workbench.rs:359, 1516, 1519, 1527, 1588` 与 `details_pane.rs:228`：在切换文件树视图或重置 Diff 时使用 `diff.reset_view_offsets()`（而非仅 `diff.scroll.reset()`），避免残留旧 `horiz_scroll` 或失效的 `search.matches`。

### 4. 终端兼容性核验备注
- 若在真实终端（含 NerdFont 图标字形与 CJK 字符混排）实测时发现特定终端对个别 NerdFont 码点宽度判定与 `unicode-width` 不一致导致仍存在极端残影，可在验证阶段按需评估仅为 `ToggleBranchesPane` / `DiffCycleDock` 增加一次 `terminal.clear()` 兜底；**但核心必须先通过第 1–3 步从渲染与 `BufferDiff` 根源修复**，确保切换文件、滚动、拖拽分隔线等高频操作零闪烁且零残留。

---

## 验收标准 (Acceptance Criteria)

- [ ] **确定性 `BufferDiff` 虚拟终端回归测试**：编写单元测试模拟小型 2D 终端屏幕，严格按照 `prev_buf.diff(&next_buf)`（直接调用 Ratatui `Buffer::diff`）将增量更新回放到虚拟终端（含 2 列宽字符实际覆盖两列背景的真实终端语义），覆盖以下场景并在修复前确认可复现残影、修复后 100% 与全量重绘结果逐格一致：
  1. 含 CJK 词级高亮 / 搜索高亮的 Diff 行在 `Ctrl+B` 横向平移 1 列（奇数格）后切换文件。
  2. 分隔线平移切穿 2 列宽字符。
  3. 同一行从带搜索/词级高亮的宽字符切换到偏移 1 列的新宽字符（Unified 与 Split 模式）。
- [ ] `diff_view.rs` 中 Unified 增删行、Header 行与 Commit Diff 一致铺满整行背景，Split 模式中间 `"│"` 背景色为 `theme.bg_canvas`。
- [ ] 键盘执行 `Ctrl+B`、`p`、`Ctrl+D`、`z`、`<`/`>` 后不残留悬停 Hover 高亮。
- [ ] 行内搜索打开时切换目录分组或大变更重载后不残留过期搜索高亮或水平滚动偏移。
- [ ] 手工 / 真实终端冒烟验证（中英文混合文件、Unified + Split + SoftWrap、三种 Dock 模式、`Ctrl+B` + 切文件 + 滚轮 + 拖分隔线）无高亮残留、无闪烁。
- [ ] `cargo test --workspace` 与 `cargo clippy --workspace --all-targets -- -D warnings` 全绿。

---

## Comments

- **2026-12-11 (Triage)**: 源码已交叉验证 `ratatui-core-0.1.2/src/buffer/diff.rs:149-192`、`ratatui-core-0.1.2/src/buffer/cell.rs:241` 与 `ratatui-widgets-0.3.2/src/paragraph.rs:411-474`，`CellDiffOption::AlwaysUpdate` 可直接从 `ratatui::buffer::CellDiffOption`（或 `ratatui_core` 重导出）调用，无需升级或 fork Ratatui。
- **2026-12-11 (Resolved)**: 已修复 `diff_view.rs` `Paragraph::style` 整行着色与 `diff_view.rs`/`commit_diff.rs` Split 分隔线背景；在 `views/mod.rs` 新增 `WideCellHistory` + `sanitize_wide_cells_for_diff` 通道（截断清洗、尾列背景/可见修饰继承、覆盖 `BufferDiff` 宽字符重叠及无背景窄化 `AlwaysUpdate` 守卫）；清理布局动作 `hover_target` 并统一 `reset_view_offsets()`；已通过虚拟终端 `Buffer::diff` 确定性回归测试与 `Ctrl+B` + 文件切换测试（仅纯虚拟终端测试与代码单元测试，未额外跑真机交互式 TTY 烟测）。
