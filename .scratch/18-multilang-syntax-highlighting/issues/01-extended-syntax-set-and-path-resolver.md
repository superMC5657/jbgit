# 01: 接入 `two-face` 扩展语法集与重构 `find_syntax` 路径/别名/Shebang 识别

Status: resolved
Spec: [../spec.md](../spec.md)
Milestone: M15 — 多语言语法高亮与配色体系升级
Priority: P0

- **关联文件**：
  - `Cargo.toml`（`syntect` 依赖与 `[profile.dev.package.*]` 优化项）
  - `crates/jbgit-tui/Cargo.toml`
  - `crates/jbgit-tui/src/syntax.rs`（`assets()` `:64-77`、`find_syntax()` `:84-94`、`HighlightedDiff::build_cancellable_hunks` `:131-219`、`HighlightedFile::build_cancellable` `:229-287`、`highlight_single_line` `:319-365`）

---

## 1. 背景与问题定位

1. **内置语法集残缺**：`crates/jbgit-tui/src/syntax.rs:66` 使用 `SyntaxSet::load_defaults_newlines()`，仅含 `syntect 5.3.0` 默认的 75 条 Sublime 精简语法。Rust (`.rs`) 等传统语言正常高亮，但 **TypeScript (`.ts`)、TSX (`.tsx`)、JSX (`.jsx`)、`.mjs`/`.cjs`、TOML (`.toml`)、Vue (`.vue`)、Svelte (`.svelte`)、Kotlin (`.kt`)、Swift (`.swift`)、Dockerfile、SCSS、Terraform (`.tf`)、PowerShell (`.ps1`)、Zig (`.zig`)、Nix (`.nix`)、Protobuf (`.proto`)、CMake、INI** 等高频现代语言全部缺失，直接回退为 `Plain Text`。
2. **`find_syntax()` 路径解析缺陷**（`syntax.rs:84-94`）：
   ```rust
   let ext = path.rsplit('.').next().unwrap_or("");
   assets.ss.find_syntax_by_extension(ext).or_else(|| {
       let name = path.rsplit('/').next().unwrap_or(path);
       assets.ss.find_syntax_by_name(name)
   })
   ```
   - 带目录的无扩展名文件（如 `sub/Makefile`、`sub/Gemfile`、`sub/Rakefile`、`sub/SConstruct`、`docker/Dockerfile`）调用 `rsplit('.').next()` 会得到含斜杠的整条路径；后续 `find_syntax_by_name` 又把文件名当语法名查，除 `Makefile` 恰好同名外全部失效。
   - Dotfile（如 `.bashrc`、`.bash_profile`、`.profile`）调用 `rsplit('.').next()` 丢掉了前导 `.`，无法匹配语法集内注册的 `".bashrc"`。
   - 不支持复合扩展名（如 `types.d.ts`、`page.html.erb`）、Windows 反斜杠路径 `\`、扩展名别名（如 `.mts`/`.cts`/`.mjs`/`.cjs`/`.jsonc`/`.mdx`）以及无扩展名脚本的首行 shebang 检测（`#!/usr/bin/env bash`、`#!/usr/bin/env python3`、`#!/usr/bin/env node`）。

---

## 2. 任务清单

- [x] **接入 `two-face`（`bat` 同源扩展语法集）并保持纯 Rust `fancy-regex` 后端对齐**：
  - 在根 `Cargo.toml` 与 `crates/jbgit-tui/Cargo.toml` 引入 `two-face`，禁用默认 features 并启用 `syntect-fancy`（与工作区 `syntect` 的 `default-fancy` 严格一致，避免引入 Oniguruma C 依赖破坏 Windows / 跨平台构建）；
  - 如有需要，在 `[profile.dev.package.*]` 为解压/反序列化重计算依赖保留 `opt-level = 3`，确保 Dev 下 `warmup_syntax_assets()` 冷启动耗时可控；
  - 将 `syntax.rs:66` 的 `SyntaxSet::load_defaults_newlines()` 替换为 `two_face::syntax::extra_newlines()`（注意确认 `two_face` 导出的 `syntect` 版本与工作区 `syntect 5` 统一，避免双份 `syntect` 编译）；
  - **关键实测门禁**：编写并运行单测验证 `tsx`、`ts`、`jsx`、`js`、`mjs`、`toml`、`vue`、`svelte`、`kt`、`swift`、`dockerfile`、`scss`、`tf`、`ps1`、`zig`、`nix`、`proto`、`cmake`、`graphql`、`ini` 在 `syntect-fancy` 下的解析与分词结果：
    - 若任一 P0 核心语言（`tsx` / `ts` / `jsx` / `toml`）因 `fancy-regex` 限制在 `two-face` 的 `syntect-fancy` dump 中被排除或分词异常，不得静默降级为 `Plain Text`，需在实施记录中明确列出差异，并通过兼容 `fancy-regex` 的轻量补丁语法定义（`into_builder()` 追加）兜底或升级讨论后端取舍。
- [x] **重构 `find_syntax()` 为分层匹配链**：
  - 新增统一路径解析函数 `find_syntax<'a>(assets: &'a SyntaxAssets, path: &str, first_line: Option<&str>) -> &'a SyntaxReference`；
  - 先按 `'/'` 与 `'\\'` 拆分提取 `file_name`（忽略空段与尾部斜杠），按以下优先级匹配：
    1. **完整文件名精确匹配**：`find_syntax_by_extension(file_name)`（直接修复 `sub/Makefile`、`sub/Gemfile`、`sub/Rakefile`、`sub/SConstruct`、`docker/Dockerfile`、`.bashrc`、`.profile`、`CMakeLists.txt` 等）；
    2. **常见前缀/模式文件名别名**：如 `Dockerfile.*` / `Containerfile*` → `Dockerfile`、`Makefile.*` / `GNUmakefile` → `Makefile`、`.env` / `.env.*` → `Bourne Again Shell (bash)`（或 `DotENV` 若语法集包含）、`Cargo.lock` / `poetry.lock` / `Pipfile.lock` → `TOML` / `JSON`、`justfile` / `Justfile` → 语法集内 `Just`（若无则回退 `Makefile`）；
    3. **复合扩展名匹配**：当 `file_name` 含多个 `.` 且非仅前导 `.` 的 dotfile 时，尝试最后两段扩展名（例如 `d.ts`、`html.erb`、`css.erb`、`js.erb`、`blade.php`）；
    4. **单扩展名精确匹配**：提取最后一段扩展名调用 `find_syntax_by_extension(ext)`；
    5. **现代扩展名别名映射表**（仅在前面未命中时作为兜底，不覆盖语法集已有精确定义）：
       - `mts` / `cts` → `ts`
       - `mjs` / `cjs` → `js`
       - `jsonc` / `json5` / `webmanifest` → `json`
       - `mdx` → `md`
       - `kts` → `kt`
       - `dockerfile` / `containerfile` → `Dockerfile`
       - `conf` / `cfg` / `editorconfig` / `gitconfig` → `ini`
       - `zsh` / `zprofile` / `zshrc` / `zshenv` → `sh`
    6. **首行 Shebang 识别**：当 `first_line` 存在且以上路径规则均未命中（避免覆盖显式扩展名），调用 `assets.ss.find_syntax_by_first_line(line)`；
    7. **最终兜底**：`assets.ss.find_syntax_plain_text()`。
- [x] **透传 `first_line` 到各高亮入口**：
  - `HighlightedFile::build_cancellable`：从 `content.split('\n').next()` 提取首行（需限制长度 `<= MAX_SYNTAX_LINE_BYTES` 以防压缩单行触发首行正则回溯）；
  - `HighlightedDiff::build_cancellable_hunks`：当首个 hunk 存在 `new_lineno == Some(1)` 或 `old_lineno == Some(1)` 的非 `NoNewline` 行时提取该行作为 `first_line`；
  - `highlight_single_line`：传入 `None`（单行无上下文，仅按路径识别，并保留现有 `Plain Text` 早退与线程局部 LRU 缓存）。
- [x] **验证性能与安全护栏无回退**：
  - 保持 `MAX_SYNTAX_LINE_BYTES = 2048`、`MAX_DIFF_FILE_BYTES = 4 MiB`、每 64 行取消检查、单流 `Context` 优化不变；
  - 补充一组压缩超长 `.tsx` / `.ts` 行（`> 2048 B`）与中途取消测试，确保新语法不会引发回溯卡死。

---

## 3. 验收标准与回归测试

- **多语言识别与分词单测（`crates/jbgit-tui/src/syntax.rs`）**：
  - `.tsx`（含 `import`、`interface`、泛型箭头函数与 JSX 元素 `<Button onClick={fn}>ok</Button>`）命中非 `Plain Text` 语法并产出多类不同颜色的 `SyntaxToken`；
  - `.ts` / `.mts` / `.cts` / `.d.ts` / `.jsx` / `.mjs` / `.cjs` / `.toml` / `.vue` / `.svelte` / `.kt` / `.swift` / `.scss` / `Dockerfile` / `.ps1` / `.tf` / `.proto` 全部命中对应非 `Plain Text` 语法并产出高亮 token；
  - 路径与文件名回归用例：`sub/Makefile`、`nested/dir/Gemfile`、`nested\win\path\app.tsx`、`deploy/Dockerfile.prod`、`.bashrc`、`.env.local`、`Cargo.lock` 全部命中正确语法而非 `Plain Text`；
  - 无扩展名脚本 `scripts/deploy` 配合首行 `#!/usr/bin/env bash` 与 `#!/usr/bin/env python3` 通过 `HighlightedFile` / `HighlightedDiff` 正确识别为 Shell / Python；
  - `20 KB` 压缩单行 `.tsx` 跳过分词且不卡顿，取消标志置位后快速返回 `None`。
- **全量检查**：
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo clippy -p jbgit-tui --features graphics-protocol --all-targets -- -D warnings`
  - `cargo test --workspace`

## Comments

- **2026-12-09**：基于对 `crates/jbgit-tui/src/syntax.rs` 与 `syntect 5.3.0` 内置 75 条语法包的实测审计创建本 P0 工单。
- **2026-12-09（实施记录）**：
  - 接入 `two-face = "0.5"`（`0.5.3+bat-0.27.0`，`default-features = false`, `features = ["syntect-fancy"]`），与工作区 `syntect v5.3.0` 统一、零 `onig` C 依赖；在根 `Cargo.toml` 为 `two-face`/`bincode`/`miniz_oxide` 补充 `[profile.dev.package.*] opt-level = 3`。
  - **`syntect-fancy` 实测覆盖差异与兜底**：
    - `tsx`/`ts`/`mts`/`cts`/`d.ts`/`js`/`mjs`/`cjs`/`toml`/`vue`/`svelte`/`kt`/`kts`/`swift`/`scss`/`less`/`Dockerfile`/`tf`/`zig`/`nix`/`proto`/`CMakeLists.txt`/`graphql`/`ini`/`jsonc`/`dart`/`ex`/`cs`/`php`/`sql`/`zsh`/`.gitignore`/`.editorconfig` 均直接命中 `two-face` 扩展语法并产出多色 token；
    - `.jsx`：`two-face` `syntect-fancy` 排除 Oniguruma-only 的 `JavaScript (Babel)`，通过扩展名别名表将 `jsx` 映射至内置的 `TypeScriptReact (tsx)`（JSX 严格超集），完整保留标签/属性/表达式高亮；
    - `.ps1`/`.psm1`/`.psd1`：`two-face` `syntect-fancy` 排除上游 PowerShell 语法，通过 `SyntaxSet::into_builder()` 追加内置轻量 `fancy-regex` 兼容 `PowerShell` 语法定义（支持 `#!/usr/bin/env pwsh`）。
  - 完成 7 级分层 `find_syntax()` 与 `HighlightedDiff` / `HighlightedFile` 首行 shebang 透传，并通过 `cargo clippy --workspace --all-targets -- -D warnings`、`cargo clippy -p jbgit-tui --features graphics-protocol --all-targets -- -D warnings` 与 `cargo test --workspace`。
