# Spec 18: 多语言语法高亮扩展、路径识别加固与主题 Scope 补齐（Phase 13）

- **Feature Slug**：`18-multilang-syntax-highlighting`
- **目录**：`.scratch/18-multilang-syntax-highlighting/`
- **里程碑**：`M15 — 多语言语法高亮与配色体系升级`
- **下属 Issues**（2 个已解决主线工单 + 1 个待评审扩展工单）：
  - [`01-extended-syntax-set-and-path-resolver.md`](./issues/01-extended-syntax-set-and-path-resolver.md)（**P0** · `resolved` · 接入 `two-face` 扩展语法集并重构 `find_syntax()` 路径/别名/shebang 识别）
  - [`02-textmate-scopes-and-theme-flavor-syntax-palettes.md`](./issues/02-textmate-scopes-and-theme-flavor-syntax-palettes.md)（**P1** · `resolved` · Blocked by `01` · 扩充 TextMate Scope 规则并打通 `ThemeFlavor` / `[syntax]` 主题配色联动）
  - [`03-custom-syntax-extensions-and-user-grammars.md`](./issues/03-custom-syntax-extensions-and-user-grammars.md)（**P2** · `needs-triage` · Blocked by `01` · 用户级扩展名映射与 `<config_dir>/syntaxes/` 自定义 `.sublime-syntax` 加载）
- **关联源码与文档**：
  - `Cargo.toml`、`crates/jbgit-tui/Cargo.toml`
  - `crates/jbgit-tui/src/syntax.rs`
  - `crates/jbgit-tui/src/app/types.rs`、`crates/jbgit-tui/src/session.rs`
  - `crates/jbgit-tui/src/views/conflict_merge.rs`、`crates/jbgit-tui/src/patch_view.rs`
  - `crates/jbgit-tui/src/config/{mod.rs, jbgit_config.rs, theme_config.rs}`
  - `crates/jbgit-tui/src/config/defaults/themes/{darcula.toml, catppuccin-mocha.toml, gruvbox-dark.toml}`
  - `crates/jbgit-tui/src/theme/mod.rs`
  - `docs/manual.md`、`crates/jbgit-tui/src/config/defaults/jbgit.default.toml`

---

## 1. 背景与现状诊断

`jbgit` 所有代码视图（Log/Commit/Stash/FileHistory/SelectionHistory Diff、Stage Workbench 三文档 Diff、Annotate/Blame、Tree Browser 文件预览、三窗格 Conflict Merger 与 Patch 视图）均复用 [crates/jbgit-tui/src/syntax.rs](../../crates/jbgit-tui/src/syntax.rs) 的异步可取消 `syntect` 管线（Spec 10 确立）。

源码审计与 `syntect 5.3.0` 内置 `default_newlines.packdump` 实测暴露出以下 **4 类根因问题**：

1. **内置语法集过于陈旧且残缺**：
   - `assets()` 调用 `SyntaxSet::load_defaults_newlines()`，仅包含 Sublime Text 早期默认的 75 条语法定义（扣除内部 hidden 语法约 67 条）。
   - Rust (`.rs`)、C/C++、Go、Java、Python、Ruby、JS (仅 `.js`) 等传统语言可用，但**现代前端与工程高频语言大面积缺失**，直接降级为 `Plain Text`：
     - **前端 / JS 生态**：TypeScript (`.ts`, `.mts`, `.cts`, `.d.ts`)、**TSX** (`.tsx`)、JSX (`.jsx`)、`.mjs`/`.cjs`、Vue (`.vue`)、Svelte (`.svelte`)、SCSS/Less、GraphQL、JSONC/JSON5
     - **现代后端 / 系统 / 移动**：Kotlin (`.kt`, `.kts`)、Swift (`.swift`)、Dart (`.dart`)、Zig (`.zig`)、Elixir (`.ex`, `.exs`)、Protobuf (`.proto`)
     - **配置 / DevOps / 脚本**：TOML (`.toml` — 连本仓库自身的 `Cargo.toml` 也无高亮)、Dockerfile、Terraform/HCL (`.tf`)、CMake (`CMakeLists.txt`, `.cmake`)、Nix (`.nix`)、PowerShell (`.ps1`)、INI / `.env` / `.gitignore` / `.editorconfig`
2. **`find_syntax()` 路径解析存在明显缺陷**（`syntax.rs:84-94`）：
   - `path.rsplit('.').next()` 对带目录的无扩展名文件（如 `sub/Makefile`、`sub/Gemfile`、`sub/Rakefile`、`sub/SConstruct`）会返回整条路径；后续 `find_syntax_by_name(name)` 又误把文件名当语法名查，导致除 `Makefile` 外全部失败。
   - Dotfile（如 `.bashrc`、`.profile`）调用 `rsplit('.').next()` 会丢弃前导 `.`，无法命中 `syntect` 注册的 `".bashrc"`。
   - 未兼容 Windows 反斜杠 `\`、双扩展名（`.d.ts`、`.html.erb` 等）以及无扩展名脚本的 **shebang 首行识别**（`find_syntax_by_first_line`）。
3. **TextMate Scope 规则严重偏窄**（`DARCULA_TM_THEME`，`syntax.rs:28-55`）：
   - 仅有 7 组偏传统后端语言的 scope 规则，缺少 JSX/TSX/HTML 标签与属性（`entity.name.tag`、`support.class.component`、`entity.other.attribute-name`）、OOP 类/接口（`entity.name.class`、`entity.name.interface`）、JSON/YAML/TOML/CSS 键名与节名（`support.type.property-name`、`meta.object-literal.key`、`entity.name.tag.yaml`、`entity.name.section`）、Markdown 标记（`markup.*`）以及装饰器/宏（`meta.decorator`、`meta.annotation`）。
   - 即使补上 TSX 语法包，`<MyComponent disabled={true} />` 的标签名与属性仍会呈现默认灰白色 `#BCBEC4`。
4. **语法配色未与 `ThemeFlavor` 联动**：
   - `jbgit` 已支持 `darcula`、`catppuccin-mocha`、`gruvbox-dark` 与自定义 `theme.toml`，但 `syntax.rs` 始终写死单份 Darcula 颜色，切换主题后代码前景色不跟随变化。

---

## 2. 技术路线决策

继续沿用 Spec 10 / Spec 16 确立的**异步可取消 `syntect` 管线**（不迁移至 Tree-sitter，避免引入 C/C++ grammar 编译链、大体积静态库与 Diff 局部片段 AST 容错重写成本），采用 **`two-face`（`bat` 同源扩展语法集）+ 路径识别重构 + 主题驱动 TextMate Scope** 路线：

- **正则后端约束**：工作区当前使用 `syntect` 的 `default-fancy`（纯 Rust `fancy-regex`，Windows / 跨平台零 Oniguruma C 依赖）。接入 `two-face` 时优先启用 `syntect-fancy` 对齐后端；**Issue 01 必须通过自动化测试实测验证核心语言清单（尤其 `tsx`/`ts`/`jsx`/`mjs`/`toml`/`vue`/`svelte`/`kt`/`swift`/`dockerfile`/`scss`/`ps1`）在 `syntect-fancy` 下全部命中且产出非空语义 token**。
  - 若验证发现任一 P0 核心语言（`tsx` / `ts` / `jsx` / `toml`）在 `two-face` 的 `syntect-fancy` dump 中被上游排除，需在 Issue 01 中明确评估并落实兜底（优先使用兼容 `fancy-regex` 的轻量补丁语法定义合并进 `SyntaxSetBuilder`，除非不可行才评估切 `onig` 后端并更新 CI/跨平台构建矩阵）。
- **性能与安全护栏保持不变**：
  - 保留 `warmup_syntax_assets()` 后台预热，UI 主线程启动与渲染绝不同步加载或运行全量高亮。
  - 保留 `MAX_SYNTAX_LINE_BYTES = 2048`、`MAX_DIFF_FILE_BYTES = 4 MiB`、每 64 行协作式取消检查与单流 `Context` 零重复高亮优化。
  - 保留 Release 二进制体积合理性（预期增量约 ~0.6–1.5 MiB）。

---

## 3. 核心需求清单

- **R1. 现代多语言语法覆盖**
  - 开箱支持 `tsx`、`ts`、`mts`、`cts`、`d.ts`、`jsx`、`js`、`mjs`、`cjs`、`vue`、`svelte`、`scss`、`less`、`css`、`html`、`json`、`jsonc`、`toml`、`yaml`、`md`、`rs`、`go`、`py`、`java`、`kt`、`kts`、`swift`、`c`/`cpp`/`h`/`hpp`、`cs`、`php`、`rb`、`sh`/`bash`/`zsh`/`ps1`、`sql`、`dockerfile`、`tf`、`cmake`、`proto`、`zig`、`nix`、`graphql`、`ini` 等主流开发语言与配置文件。
- **R2. 健壮的语法匹配链 (`find_syntax`)**
  - 统一规范 `/` 与 `\` 路径分隔符，按「完整文件名（保留前导 `.`）→ 复合扩展名 → 单扩展名 → 扩展名/文件名别名表 → 首行 shebang 识别 → `Plain Text`」顺序解析。
- **R3. 完备的 TextMate Scope 与主题联动**
  - 补全 JSX/TSX 标签与属性、类/接口、JSON/YAML/TOML/CSS 键名与节名、Markdown 标记、装饰器/注解/宏、转义字符与正则等常用 TextMate scope。
  - 语法配色随内置 `ThemeFlavor`（`darcula`、`catppuccin-mocha`、`gruvbox-dark`）自动切换，并在 `theme.toml` / `themes/<flavor>.toml` 中支持可选 `[syntax]` 节覆盖（向后兼容旧配置文件）。
- **R4. 零性能与架构回退**
  - 不在 UI 渲染热路径引入同步高亮阻塞，不破坏 `TuiSession` 确定性测试模型与 `LazyWordDiffCache` / `DiffLineRenderOptions` 渲染行为。

---

## 4. 非目标（Out of Scope）

- 不引入 `tree-sitter` 替换 `syntect`。
- 不实现终端内交互式语法主题编辑器（主题定制继续通过 TOML 配置文件完成）。
- 不引入需要联网动态下载语法包的机制（内置语法需离线开箱即用）。

---

## 5. 验收与门禁

- 每个 Issue 均配套针对性单元测试（覆盖多语言 token 断言、路径/dotfile/shebang 解析、TSX 标签/属性着色、多主题配色切换与向后兼容解析）。
- 全量门禁：
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo clippy -p jbgit-tui --features graphics-protocol --all-targets -- -D warnings`
  - `cargo test --workspace`
  - 若 `Cargo.lock` 更新，需确认离线/CI 构建（含 Windows MSVC/GNU、Linux、macOS）无新增系统级 C 工具链破坏。
