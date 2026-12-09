# 03: 用户级扩展名映射配置与自定义 `.sublime-syntax` 语法目录加载

Status: needs-triage
Spec: [../spec.md](../spec.md)
Milestone: M15 — 多语言语法高亮与配色体系升级
Priority: P2
Blocked by: 01

- **关联文件**：
  - `crates/jbgit-tui/src/config/jbgit_config.rs`（`DiffSection` / `DiffSectionOverlay`）
  - `crates/jbgit-tui/src/config/defaults/jbgit.default.toml`
  - `crates/jbgit-tui/src/config/mod.rs`（配置目录发现链）
  - `crates/jbgit-tui/src/syntax.rs`
  - `docs/manual.md`

---

## 1. 背景与动机

在 Issue 01 接入 `two-face` 覆盖 150+ 主流语言后，部分团队仍会使用小众 DSL、框架私有后缀或公司内部格式（如小程序 `.wxml` / `.wxss`、`.vue2`、`.mdx`、自定义 `.conf` 变体或尚未收录的私有 `.sublime-syntax` 语法）。

本工单作为可选扩展能力（`needs-triage`，待确认是否纳入当前版本），提供零重编译的用户级扩展口。

---

## 2. 候选任务清单

- [ ] **扩展名映射覆盖（`jbgit.toml` `[diff.syntax_extensions]`）**：
  - 在 `DiffSection` 新增 `syntax_extensions: BTreeMap<String, String>`（默认空，四层配置按 key 增量合并，例：`wxml = "HTML"`, `wxss = "CSS"`, `mdx = "Markdown"`）；
  - 在 `find_syntax()` 中赋予用户显式配置高于内置默认扩展名/别名表的优先级（匹配语法名或扩展名 token）。
- [ ] **用户自定义语法目录（`<config_dir>/syntaxes/*.sublime-syntax`）**：
  - 启动后台初始化 `SyntaxSet` 时，按既有配置目录发现链扫描可选 `syntaxes/` 子目录；
  - 若目录存在且非空，通过 `SyntaxSet::into_builder()` + `add_from_folder` 追加加载自定义 `.sublime-syntax`（单个语法解析失败仅记录非致命诊断警告，不阻断内置语法集加载与 UI 启动）；
  - 若用户未放置任何自定义语法文件，零额外构建开销，直接沿用预编译的 `two-face` 二进制 dump。
- [ ] **文档与默认配置模板更新**：
  - 在 `crates/jbgit-tui/src/config/defaults/jbgit.default.toml` 添加注释示例，并同步更新 `docs/manual.md`。

---

## 3. 验收标准（若排入实施）

- 单测验证 `[diff.syntax_extensions]` 可将 `.wxml` 映射至 `HTML` 高亮且支持四层配置覆盖；
- 单测验证临时配置目录 `syntaxes/demo.sublime-syntax` 可被正常加载并高亮自定义扩展名文件，且损坏的 `.sublime-syntax` 不会导致 panic 或破坏内置语法高亮；
- `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test --workspace` 通过。

## Comments

- **2026-12-09**：作为多语言高亮扩展的 P2 可选增强项创建，标为 `needs-triage` 供维护者评估排期优先级（Issue 01 + 02 即可独立闭环 TSX 与主流多语言高亮体验）。
