# Issue 03 — `jbgit.toml` 支持停靠面板默认模式与核心视图默认项

- **Status**: `resolved`
- **Spec**: `19-log-diff-ergonomics-and-config-defaults`
- **Milestone**: `M16`
- **Priority**: `P2`
- **Crates**: `jbgit-tui`

---

## 问题背景

当前 `[layout]` 已支持配置 `log_diff_right_ratio` 与 `log_diff_bottom_ratio`，但 `[2 Log]` Diff 预览面板的默认停靠模式（`DiffPreviewDock`：`Details` / `Right` / `Bottom`）硬编码为 `DiffPreviewDock::Details`（`crates/jbgit-tui/src/log_view/details_pane.rs:95`），无法在 `jbgit.toml` 中指定默认停靠位置。

同时，经全仓配置项审计（见 [`spec.md`](../spec.md) 第 4 节），还有 4 个与停靠/面板布局和 Diff 展示强关联的核心默认项目前硬编码在 Rust 中，若不同步开放会影响停靠配置的开箱体验：
1. `[log].diff_preview`：若用户配置了 `diff_dock = "right"` 或 `"bottom"`，启动后仍需每次手按 `Ctrl+D` 展开预览。
2. `[log].branches_pane`：左侧分支分栏目前仅支持 `NARROW_WIDTH = 110` 硬编码自动折叠，无法配置默认展开或默认收起。
3. `[log].group_changes_by_dir`：Log / Stash / Reflog 的变更文件树默认按目录分组硬编码为 `true`。
4. `[diff].side_by_side`：Diff 并排/统一模式默认硬编码为 `false`（且现状中 `ReflogState` 与 `PushDialogState` 打开时均未继承 `side_by_side`，与 `FileHistoryState` / `AnnotateState` 不一致）。

---

## 设计方案

### 1. 新增配置 Schema（向后兼容，默认值与现行行为 100% 一致）

在 `crates/jbgit-tui/src/config/defaults/jbgit.default.toml` 与 `crates/jbgit-tui/src/config/jbgit_config.rs`（含对应的 `*Overlay` 结构体、`merge_overlay` 与 `validate`）中新增：

```toml
[log]
# Diff preview dock position: "details" (nested in Details pane) | "right" | "bottom"
diff_dock = "details"
# Open Log diff preview pane automatically on startup
diff_preview = false
# Left Branches pane initial state: "auto" (collapse on narrow width) | "expanded" | "collapsed"
branches_pane = "auto"
# Group changed files by directory in Log / Stash / Reflog trees
group_changes_by_dir = true

[diff]
# Show diffs in side-by-side split view by default (false = unified)
side_by_side = false
```

新增枚举类型（`Deserialize` + `Serialize` + `Debug` + `Clone` + `Copy` + `PartialEq` + `Eq`，`#[serde(rename_all = "kebab-case")]` / `lowercase`）：
- `DiffDockSetting`: `Details` (`"details"`) | `Right` (`"right"`) | `Bottom` (`"bottom"`)，提供 `to_dock(self) -> DiffPreviewDock`。
- `BranchesPaneMode`: `Auto` (`"auto"`) | `Expanded` (`"expanded"`) | `Collapsed` (`"collapsed"`)。

### 2. 启动初始化与全视图透传接线

1. **`DetailsPaneState` & `LogWorkbench`（`crates/jbgit-tui/src/log_view/details_pane.rs`, `workbench.rs`, `app/state.rs`）**：
   - `AppState::from_config` 初始化 `log.details.diff_dock = config.jbgit.log.diff_dock.to_dock()`。
   - `log.details.show_diff = config.jbgit.log.diff_preview`。
   - `log.details.changes.group_by_dir = config.jbgit.log.group_changes_by_dir`。
   - `log.details.diff.side_by_side = config.jbgit.diff.side_by_side`。
2. **`BranchesPaneState`（`crates/jbgit-tui/src/log_view/branches_pane.rs`, `app/state.rs`）**：
   - `BranchesPaneMode::Auto`：保持现行默认（`hidden_by_user = false`, `forced_open = false`，宽度 `< 110` 自动折叠）。
   - `BranchesPaneMode::Expanded`：`hidden_by_user = false`, `forced_open = true`（即使窄终端也默认展开，用户按 `Ctrl+B` 后按常规切换）。
   - `BranchesPaneMode::Collapsed`：`hidden_by_user = true`, `forced_open = false`（即使宽终端也默认收起，用户按 `Ctrl+B` 后展开）。
3. **其他 Diff / 变更树宿主统一透传**：
   - `[1 Commit]`（`app/state.rs`）：`commit.diff.side_by_side = config.jbgit.diff.side_by_side`。
   - `[3 Stash]`（`app/state.rs`）：`stash.diff.side_by_side = config.jbgit.diff.side_by_side`；`stash.changes.group_by_dir = config.jbgit.log.group_changes_by_dir`。
   - `FileHistory`（`app/dispatch.rs:1287-1293`）：已继承 `self.log.details.diff.side_by_side`，保持一致。
   - `Annotate`（`app/dispatch.rs:1774-1780`）：已继承 `self.log.details.diff.side_by_side`，保持一致。
   - `Reflog`（`app/dispatch.rs:2912-2917`, `log_view/reflog.rs`）：补充透传 `side_by_side`（跟随 `self.log.details.diff.side_by_side`）与 `changes.group_by_dir`（跟随 `self.config.jbgit.log.group_changes_by_dir`），并将 `whitespace` / `soft_wrap` 与 `FileHistory` / `Annotate` 对齐。
   - `PushDialog`（`app/git_workflows.rs:1878-1890`）：补充透传 `pd.diff.side_by_side = self.config.jbgit.diff.side_by_side`（或 `self.log.details.diff.side_by_side`）。

### 3. 文档与示例同步
- 更新 `docs/manual.md` 中 `[log]` 与 `[diff]` 配置表及示例片段，清楚说明新增键的合法值、默认值与对应快捷键（`p` / `Ctrl+D` / `Ctrl+B` / `s`）。

---

## 验收标准 (Acceptance Criteria)

- [ ] 默认配置下（用户未配置任何新字段）所有初始状态与现行行为完全一致。
- [ ] 在全局或仓库级 `.jbgit/jbgit.toml` 中设置 `[log].diff_dock = "right"` / `"bottom"` / `"details"` 与 `diff_preview = true`，启动后 `[2 Log]` 立即按对应停靠模式与展开态渲染，并正确使用 `[layout]` 中对应的 `log_diff_right_ratio` / `log_diff_bottom_ratio`。
- [ ] `[log].branches_pane = "collapsed"` 在宽屏（如 160 列）下默认收起分支栏，`"expanded"` 在窄屏（如 96 列）下默认展开，`"auto"` 保持原 110 列自动阈值，且运行期 `Ctrl+B` 切换均正常。
- [ ] `[log].group_changes_by_dir = false` 使 Log / Stash / Reflog 变更树默认平铺展示文件。
- [ ] `[diff].side_by_side = true` 使 Log / Commit / Stash / FileHistory / Reflog / PushDialog / Annotate 的 Diff 视图全部默认以并排模式打开。
- [ ] 四层配置合并（default → global → repo `.jbgit/jbgit.toml`）覆盖正确；非法枚举值（如 `diff_dock = "top"`）产生清晰可定位的 TOML 反序列化诊断并安全回退默认值，不 panic。
- [ ] 补齐配置解析、叠加合并与 `AppState::from_config` 初始状态单元测试；更新 `docs/manual.md`。
- [ ] `cargo test --workspace` 与 `cargo clippy --workspace --all-targets -- -D warnings` 全绿。

---

## Comments

- **2026-12-11 (Triage)**: 本工单覆盖用户直接请求的停靠面板默认配置及最核心的 4 项关联默认模式；其余全量审计发现的 `[log]`/`[commit]`/`[annotate]`/`[layout]` 扩展默认项拆至 Issue 04（P3），避免单次改动过大。
- **2026-12-11 (Resolved)**: 已在 `jbgit_config.rs` / `jbgit.default.toml` 新增 `DiffDockPref`、`BranchesPanePref`、`[log].diff_preview`、`[log].group_changes_by_dir`、`[diff].side_by_side` 与 Overlay 抗脏值回退解析，并完成 Log/Branches/Commit/Stash/Reflog/PushDialog 启动与打开透传，更新 `docs/manual.md` 与 `config/mod.rs` 单元测试。
