# Issue 04 — 补齐 `jbgit.toml` 其余视图/工作台默认模式配置

- **Status**: `resolved`
- **Spec**: `19-log-diff-ergonomics-and-config-defaults`
- **Milestone**: `M16`
- **Priority**: `P3`
- **Blocked by**: `03` (`03-jbgit-toml-dock-mode-and-core-view-defaults.md`)
- **Crates**: `jbgit-tui`

---

## 问题背景

在对 `jbgit` 全量运行期可切换视图选项与 `jbgit.toml` 进行系统对账后（完整矩阵见 [`spec.md`](../spec.md) 第 4 节），发现除 Issue 03 已覆盖的停靠面板与核心 Diff 开关外，`[log]`、`[commit]`、`[annotate]` 与 `[layout]` 中仍有一批持久化展示/工作台偏好硬编码在 Rust 初始状态里。例如：

- `[log]` 已开放了 7 项开关（`show_author_column`、`show_date_column`、`highlight_my_commits` 等），但同属 `LogPresentation` 的其余 10 项（`show_tag_names`、`show_long_edges`、`sort_type`、`first_parent_only`、`highlight_current_branch`、`highlight_merges`、`show_hash_column`、`show_signature_column`、`relative_dates`、`use_author_date`）均无法配置。
- `[commit]` 仅开放了 `warn_crlf`，但 `group_by_dir`、`show_ignored`、`signoff`、`run_hooks`、`gpg_sign` 等团队/个人高频提交默认偏好均硬编码。
- `[annotate]` 开放了 Blame 算法选项与 `gutter_width`，但视觉展示开关（`color_mode`、`show_hash`、`show_author`、`show_date`）未暴露。
- `[layout]` 已配置 11 项分隔线比例，唯独漏掉 `Reflog` 弹窗的 3 项分隔线比例。

本工单在 Issue 03 之后统一补齐这些配置项，实现「所有非一次性危险操作的视图/工作台偏好均可在 `jbgit.toml` 配置默认值」。

---

## 设计方案

### 1. `jbgit.default.toml` 与 `jbgit_config.rs` 新增字段（默认值均与现行硬编码 100% 一致）

```toml
[log]
# Graph & row presentation defaults
show_tag_names = true
show_long_edges = false
# Graph topological sort mode: "intellisort" | "topo"
sort_type = "intellisort"
first_parent_only = false
highlight_current_branch = true
highlight_merges = true
show_hash_column = false
show_signature_column = false
relative_dates = true
use_author_date = false

[commit]
group_by_dir = true
show_ignored = false
signoff = false
run_hooks = true
# Default GPG signing behavior: "auto" (respect git config) | "sign" | "no-sign"
gpg_sign = "auto"

[annotate]
# Blame gutter coloring mode: "age" | "author" | "none"
color_mode = "age"
show_hash = true
show_author = true
show_date = true

[layout]
# Reflog modal splitter ratios
reflog_ratio = 0.38
reflog_vertical_ratio = 0.55
reflog_right_ratio = 0.42
```

> **有意不纳入配置的安全护栏**：`Amend`、`Push --force`、`Push --no-verify` 等一次性高风险开关，以及临时搜索/筛选关键字与临时 `ZoomDiff` 态不加入 `jbgit.toml`。

### 2. 配置类型与各模块初始化接线

1. **配置枚举与校验（`crates/jbgit-tui/src/config/jbgit_config.rs`）**：
   - `LogSortTypeSetting`: `IntelliSort` (`"intellisort"`) | `Topo` (`"topo"`) → `jbgit_core::GraphSortType`。
   - `CommitGpgSignSetting`: `Auto` (`"auto"`) | `Sign` (`"sign"`) | `NoSign` (`"no-sign"`) → `CommitGpgSignMode`。
   - `AnnotateColorModeSetting`: `Age` (`"age"`) | `Author` (`"author"`) | `None` (`"none"`) → `AnnotateColorMode`。
   - `reflog_ratio` / `reflog_vertical_ratio` / `reflog_right_ratio` 沿用现有 `[layout]` 比例范围校验（`0.1..=0.9` 或与同节已有校验函数保持一致）。
   - 所有新增字段同步补齐 `*Overlay` 与 `merge_overlay`。
2. **`LogPresentation`（`crates/jbgit-tui/src/log_view/presentation.rs`、`app/state.rs`）**：
   - 在 `AppState::from_config`（或 `LogPresentation::from_config(&config.jbgit.log)`）中一次性映射全部 17 项 `[log]` 展示/图谱字段，避免零散逐字段赋值遗漏。
3. **`CommitWorkbench`（`crates/jbgit-tui/src/stage_view/workbench.rs`、`app/state.rs`）**：
   - 接线 `group_by_dir`、`show_ignored`、`signoff`、`run_hooks`、`gpg_sign`。
4. **`AnnotateState`（`crates/jbgit-tui/src/log_view/annotate.rs`、`app/dispatch.rs:1774`）**：
   - 打开 `Action::OpenAnnotate` 时应用 `config.jbgit.annotate` 的 `color_mode`、`show_hash`、`show_author`、`show_date`。
5. **`SplitterState`（`crates/jbgit-tui/src/widgets/splitter.rs`、`app/state.rs`）**：
   - 将 `layout.reflog_ratio`、`layout.reflog_vertical_ratio`、`layout.reflog_right_ratio` 接线至 `SplitterState::from_layout`（并确保与 `SplitterState::default()` 的现行初始值保持严格一致）。

### 3. 文档同步
- 更新 `docs/manual.md` 对应章节的完整配置项表格与说明。

---

## 验收标准 (Acceptance Criteria)

- [ ] 所有新增配置项默认值与现行代码初始状态完全一致，空/旧 `jbgit.toml` 启动零行为回归。
- [ ] `[log]` 新增 10 项配置在启动时正确驱动 `LogPresentation`、`GraphSortType` 与首次图谱构建（`first_parent_only`、`sort_type`、`show_long_edges` 等在初次加载快照时即生效）。
- [ ] `[commit]` 新增 5 项配置在启动 `[1 Commit]` 时正确初始化树分组、Ignored 显示与提交选项栏（`signoff` / `run_hooks` / `gpg_sign`）。
- [ ] `[annotate]` 新增 4 项配置在打开 Annotate 视图时生效。
- [ ] `[layout]` 3 项 Reflog 比例在打开 Reflog 弹窗时生效，且越界比例受统一校验约束。
- [ ] 补齐 TOML 默认值、四层 Overlay 合并、非法值诊断与启动状态接线单元测试；同步更新 `docs/manual.md`。
- [ ] `cargo test --workspace` 与 `cargo clippy --workspace --all-targets -- -D warnings` 全绿。

---

## Comments

- **2026-12-11 (Triage)**: 依赖 Issue 03 先落地，保持 `jbgit_config.rs` 与 `jbgit.default.toml` 的演进清晰无冲突。实施 `reflog_*_ratio` 前请先以 `widgets/splitter.rs` 现有默认常量为真值对齐初始数字。
- **2026-12-11 (Resolved)**: 已补齐 `[log]` 10 项图谱/列/排序/日期选项、`[commit]` 5 项选项、`[annotate]` 4 项展示选项与 `[layout]` Reflog 三处比例（按 `widgets/splitter.rs` 现行真值 `0.48` / `0.45` / `0.35` 对齐为 `[12, 13]` / `[9, 11]` / `[7, 13]`），接入各模块初始状态，同步更新 `docs/manual.md` 与 `config/mod.rs` 全量测试。
