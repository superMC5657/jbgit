# Issue 01 — 切换提交时变更文件树默认选中首个文件行

- **Status**: `resolved`
- **Spec**: `19-log-diff-ergonomics-and-config-defaults`
- **Milestone**: `M16`
- **Priority**: `P1`
- **Crates**: `jbgit-tui`

---

## 问题背景

在 `[2 Log]` 提交图谱中上下切换 commit 时，如果打开了 Diff 预览（无论是内嵌 `Details`、`Right` 右侧停靠还是 `Bottom` 底部停靠模式），当变更文件树启用了默认的按目录分组（`group_by_dir = true`）且首个变更位于子目录内时：

1. `LogWorkbench::reconcile_requests`（`crates/jbgit-tui/src/log_view/workbench.rs:1788`）在 `desired != self.details.changes.current_key` 时无条件执行 `self.details.changes.selected = 0`。
2. 第 `0` 行为 `ChangeRowKind::Dir` 目录节点，`ChangesTreeSession::selected_change()`（`crates/jbgit-tui/src/diff_session.rs:400-407`）返回 `None`。
3. 随后 `desired_diff_key()` 返回 `None`，`render_diff_preview()`（`crates/jbgit-tui/src/views/log_details/diff_view.rs:1304-1312`）只能显示空白占位提示（`select_file_diff`），用户每切一次 commit 都必须切焦点手动按 `↓` 才能看到第一个文件的差异。
4. 代码中 `:1812-1817` 仅在 `self.details.diff.zoomed == true` 时才会跳到首个文件行，普通/停靠预览模式下从未执行该逻辑。

同类 `selected = 0` 硬重置也广泛存在于：
- `crates/jbgit-tui/src/log_view/workbench.rs:359`（`sync_affected_filter`）、`:1516`（`ToggleGroupByDir`）、`:1525`（`ConfirmLoadManyChanges`）
- `crates/jbgit-tui/src/stash_view.rs:120, 129, 145, 243`（Stash 切换与分组切换）
- `crates/jbgit-tui/src/log_view/reflog.rs:136` 与 `crates/jbgit-tui/src/app/dispatch.rs:3172`（Reflog 切换与分组切换）
- 附带缺陷：`crates/jbgit-tui/src/app/events.rs:413-416` 在 `CommitDetailsLoaded` 处理 Reflog 时用 `bundle.changes.len()` 夹紧 `rf.changes.selected`，在 `group_by_dir = true` 下 `change_rows().len()` 大于 `bundle.changes.len()`，会导致列表底部选中行被错误回拉。

> 对照参考：`[1 Commit]` 已在 Spec #15 Issue 02 通过 `CommitWorkbench::first_file_row_idx()` 解决过同样的问题。

---

## 根因与边界条件

实现方案必须同时处理好三个关键边界条件，避免「修了切换却破坏目录操作或冷缓存场景」：

1. **冷缓存异步到达（Cache Miss）**：
   - 上下切换 commit 时，新 commit 的 `CommitChangesBundle` 往往不在 `diff_caches` 缓存中（需经过 `DETAILS_DEBOUNCE = 30ms` 与异步 `RequestCommitDetails` 返回 `EngineEvent::CommitDetailsLoaded`）。
   - 如果只在 `desired != current_key` 那一刻查缓存跳首文件，**冷缓存提交在详情返回后依然会停在 `selected = 0`（目录行）**。
2. **尊重用户显式选中目录行**：
   - 用户可以主动用 `↑`/`↓` 或鼠标点击选中目录行（以便按 `←` 折叠目录、`h` 查看目录历史、或 `.`/右键打开目录菜单）。
   - 因此不能在每次 `reconcile_requests` 里只要发现当前是目录行就强行跳走——**仅在切换上下文/数据初次就绪的待定阶段才自动定位首文件**。
3. **显式目标路径优先**：
   - `pending_select_path`（例如 `Compare with Local` 跳转指定文件）优先级必须高于「自动选中首文件」。

---

## 设计方案

在共享深模块 `ChangesTreeSession`（`crates/jbgit-tui/src/diff_session.rs`）中封装完整的待选首文件状态机，避免在 Log / Stash / Reflog 三处重复粘贴：

### 1. `ChangesTreeSession` 新增能力 (`crates/jbgit-tui/src/diff_session.rs`)
- 新增字段 `pub pending_select_first_file: bool`（默认 `false`）。
- 新增方法：
  - `pub fn first_file_row_idx(&self, store: &DiffCacheStore) -> usize`：返回 `self.change_rows(store)` 中第一条 `ChangeRowKind::File(_)` 的索引；若列表为空或全部为折叠目录则返回 `0`。
  - `pub fn set_key(&mut self, key: Option<DetailsKey>, store: &DiffCacheStore)`：
    - 更新 `self.current_key = key`，`self.selected = 0`，`self.scroll.reset()`，`self.collapsed_dirs.clear()`，`self.pending_select_first_file = key.is_some()`。
    - 立即尝试 `self.try_select_pending_path(store)`；若未命中且 `pending_select_first_file`，立即调用 `self.try_select_first_file(store)`（热缓存同步生效；冷缓存保持 `pending_select_first_file = true` 等待 `CommitDetailsLoaded`）。
  - `pub fn try_select_first_file(&mut self, store: &DiffCacheStore) -> bool`：
    - 若 `!self.pending_select_first_file`，直接返回 `false`。
    - 当 `self.current_bundle(store)` 已就绪（`Some(bundle)`）：若 `bundle.changes.is_empty()` 或 `change_rows` 存在文件行，则设置 `self.selected = self.first_file_row_idx(store)`，将 `self.pending_select_first_file = false`，并返回 `true`；若 `bundle` 尚未载入（`None`），保持 `pending_select_first_file = true` 并返回 `false`。
  - 修改 `try_select_pending_path(&mut self, store)`：当成功定位到 `pending_select_path` 时，同步清除 `self.pending_select_first_file = false`。
  - 所有显式用户交互方法（`move_selection`、`select_row`、`select_next_file`、`select_path`、`expand_or_collapse`、`expand_all`）一旦执行，均清除 `self.pending_select_first_file = false`。
  - 优化 `toggle_group_by_dir(&mut self, store: &DiffCacheStore)`：
    - 切换前记录当前已选中的文件路径 `let prev_path = self.selected_change(store).map(|c| c.path.clone())`。
    - 翻转 `self.group_by_dir` 并重置滚动。
    - 若 `prev_path` 存在且在新的 `change_rows` 中可找到，则保留选中该文件；否则落到 `self.first_file_row_idx(store)`（无文件则 `0`），并清除 `pending_select_first_file`。

### 2. 三大消费者接入统一逻辑
- **`LogWorkbench`（`crates/jbgit-tui/src/log_view/workbench.rs`）**：
  - `reconcile_requests`（`:1779-1817`）：当 `desired != self.details.changes.current_key` 时改用 `self.details.changes.set_key(desired.clone(), caches)`；随后先执行 `try_select_pending_path(caches)`，再执行 `try_select_first_file(caches)`。移除仅限 `zoomed` 的特判或保留为兜底（当用户手动停在目录行后按 `z` 进入 Zoom 时可继续自动跳到首文件）。
  - `sync_affected_filter`（`:359`）：若当前未选中有效文件或行越界，优先保留当前文件否则选 `first_file_row_idx`（或置 `pending_select_first_file = true`）。
  - `ToggleGroupByDir`（`:1516`）：改调 `self.details.changes.toggle_group_by_dir(caches)`。
  - `ConfirmLoadManyChanges`（`:1525`）：设置 `pending_select_first_file = true` 并调用 `try_select_first_file(caches)`（热缓存立刻生效，冷缓存加载完成后自动落首文件）。
- **`StashWorkbench`（`crates/jbgit-tui/src/stash_view.rs`）**：
  - `reconcile_requests`、Stash 切换与 `ToggleGroupByDir` 均复用 `ChangesTreeSession::set_key` / `try_select_first_file` / `toggle_group_by_dir`。
- **`ReflogState`（`crates/jbgit-tui/src/log_view/reflog.rs`、`app/dispatch.rs:3172`、`app/events.rs:413-416`）**：
  - `sync_selection_key` 改用 `set_key` 并在 `reconcile` / `CommitDetailsLoaded` 中调用 `try_select_first_file(caches)`。
  - 修复 `app/events.rs:413-416`：将夹紧上界由 `bundle.changes.len()` 更正为 `rf.changes.change_rows(&self.diff_caches).len()`，并在加载完成时先调用 `rf.changes.try_select_first_file(&self.diff_caches)`。

---

## 验收标准 (Acceptance Criteria)

- [ ] 在 `[2 Log]` 中无论 Diff 预览为折叠、`Details`、`Right` 还是 `Bottom` 停靠模式，上下切换提交（包括热缓存命中与冷缓存异步 `CommitDetailsLoaded` 返回）后，当首个变更在子目录内且 `group_by_dir = true` 时，变更文件树自动选中第一条 `ChangeRowKind::File` 行，Diff 预览自动加载并显示该文件差异，不再出现空白。
- [ ] 当提交只有根目录文件、无变更文件（empty commit）或 `group_by_dir = false` 时行为正确，无越界或 panic。
- [ ] 用户手动通过键盘 `↑`/`↓` 或鼠标点击选中某目录行后，后续 `reconcile_requests` 不会将光标强行拉回文件行；目录折叠、目录历史 `h` 与右键菜单均正常工作。
- [ ] 用户按 `z` 进入 Zoom 模式时，若先前手动停在目录行，依然自动前进到首个文件行以显示 Diff。
- [ ] `ToggleGroupByDir` 切换分组时，若原选中某文件则保持选中该文件，否则选中首条文件行。
- [ ] `[3 Stash]` 与 `Reflog` 弹窗在切换条目与分组时具备一致的首文件选中体验，且 `Reflog` 不再因 `bundle.changes.len()` 误夹紧底部行。
- [ ] 现有集成测试全部通过（重点核查 `context_menu_tests.rs`、`file_history_and_changes_tests.rs`、`log_tests.rs`、`navigation_tests.rs`），并新增针对冷/热缓存提交切换、手动选目录保留、分组切换与 Reflog 夹紧的单元测试。

---

## Comments

- **2026-12-11 (Triage)**: 已完成源码定位；`context_menu_tests.rs:1091` 显式调用 `ChangesSelect(Stash, 0)`，因 `select_row` 会清零 `pending_select_first_file`，可平滑兼容，实施时仍需全量核对依赖默认选中索引 `0` 的旧测试断言。
- **2026-12-11 (Resolved)**: 已在 `ChangesTreeSession` 实现 `pending_select_first_file` / `set_key` / `try_select_first_file` / `first_file_row_idx` 并接入 Log / Stash / Reflog，修复 `app/events.rs` Reflog 夹紧上界，更新 `log_tests.rs:946` 显式选目录再按 Enter，并通过新增冷/热缓存/目录保留/Reflog/Stash 回归测试。
