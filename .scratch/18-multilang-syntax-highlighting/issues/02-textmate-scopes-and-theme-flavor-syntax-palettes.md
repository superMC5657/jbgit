# 02: 扩充 TextMate Scope 规则并打通 `ThemeFlavor` / `[syntax]` 主题配色联动

Status: resolved
Spec: [../spec.md](../spec.md)
Milestone: M15 — 多语言语法高亮与配色体系升级
Priority: P1
Blocked by: 01

- **关联文件**：
  - `crates/jbgit-tui/src/syntax.rs`（`DARCULA_TM_THEME` `:28-55`、`SyntaxAssets` `:57-77`、`HighlightedDiff`、`HighlightedFile`、`highlight_single_line`）
  - `crates/jbgit-tui/src/config/theme_config.rs`（`ThemeConfig`、`ThemeFlavorData`、`ThemeConfigOverlay`）
  - `crates/jbgit-tui/src/config/defaults/themes/{darcula.toml, catppuccin-mocha.toml, gruvbox-dark.toml}`
  - `crates/jbgit-tui/src/theme/mod.rs`（`ThemePalette`）
  - `crates/jbgit-tui/src/app/types.rs`（`SyntaxJob` / `SyntaxTarget`）、`crates/jbgit-tui/src/session.rs`
  - `crates/jbgit-tui/src/views/conflict_merge.rs`、`crates/jbgit-tui/src/patch_view.rs`
  - `docs/manual.md`

---

## 1. 背景与问题定位

1. **TextMate Scope 覆盖过窄**：
   - 当前 `crates/jbgit-tui/src/syntax.rs:28-55` 的 `DARCULA_TM_THEME` 仅包含 7 组偏 Rust/C/Java 的基础 scope 规则：
     `comment`、`string`、`constant.numeric/language/character`、`keyword/storage.*`、`entity.name.function/support.function/meta.function-call`、`entity.name.type/struct/enum/trait/support.type`、`variable.parameter/variable.other.member/support.constant`。
   - 对前端（TSX/JSX/HTML/Vue/Svelte/CSS）、配置文件（JSON/YAML/TOML/INI）与文档（Markdown）的大量核心 scope 缺失，导致接入 Issue 01 的扩展语法包后仍有大片元素退化为默认前景色 `#BCBEC4`：
     - **标签与组件**：`entity.name.tag`、`support.class.component`、`punctuation.definition.tag`
     - **属性与 JSX Props**：`entity.other.attribute-name`
     - **类 / 接口 / 继承**：`entity.name.class`、`entity.name.interface`、`entity.other.inherited-class`、`support.class`
     - **配置键名与节名**：`support.type.property-name`、`meta.object-literal.key`、`entity.name.tag.yaml`、`entity.name.section`、`variable.other.key`
     - **Markdown**：`markup.heading`、`markup.bold`、`markup.italic`、`markup.raw`、`markup.inline.raw`、`markup.underline.link`、`markup.quote`
     - **装饰器 / 注解 / 宏 / 转义**：`meta.decorator`、`meta.annotation`、`punctuation.definition.annotation`、`support.macro`、`entity.name.macro`、`constant.character.escape`、`string.regexp`
2. **语法配色与 `ThemeFlavor` 脱节**：
   - `jbgit` 已内置 `darcula`、`catppuccin-mocha`、`gruvbox-dark` 三套主题与 `theme.toml` 自定义覆盖，但 `syntax.rs` 始终只加载硬编码的 `DARCULA_TM_THEME`，切换到 `catppuccin-mocha` 或 `gruvbox-dark` 后代码语法色与画布/Diff 背景不协调。

---

## 2. 任务清单

- [x] **设计语义化 `SyntaxPalette` 与可选 `[syntax]` TOML 配置节**：
  - 在 `crates/jbgit-tui/src/config/theme_config.rs` 中新增可选 `SyntaxSection`（所有字段均为 `Option<String>` hex RGB，完全向后兼容既有无 `[syntax]` 的 `theme.toml` 与自定义主题文件）：
    - `foreground`（默认回落至当前主题的 `palette.fg_primary`）
    - `comment`（斜体）
    - `string`
    - `constant`（数字 / 布尔 / 语言常量 / 转义）
    - `keyword`（关键字 / `storage.type` / `storage.modifier`）
    - `function`（函数名 / 调用 / 宏）
    - `type_name`（类型 / 类 / 接口 / 结构体 / 枚举 / Trait / React 组件）
    - `variable`（参数 / 成员 / 常量引用）
    - `tag`（HTML / XML / JSX / TSX 标签名）
    - `attribute`（HTML / JSX / TSX 属性名 / CSS 类与 ID 选择器）
    - `property`（JSON / YAML / TOML 键名 / 对象字面量键 / CSS 属性名 / TOML 节名）
    - `decorator`（装饰器 / 注解 / 宏属性）
    - `markup_heading`（Markdown 标题，粗体）
    - `markup_link`（Markdown 链接）
  - 在 `darcula.toml`、`catppuccin-mocha.toml`、`gruvbox-dark.toml` 中分别填入与各主题官方色板协调的 `[syntax]` 默认值，并将合并后的强类型 `SyntaxPalette` 挂到 `ThemePalette`（`crates/jbgit-tui/src/theme/mod.rs`）上；
  - 保证 `darcula` 预设对 Rust 现有 7 类基础 token（如 `fn` `#CF8E6D`、注释 `#7A7E85`、字符串 `#6AAB73` 等）维持视觉一致，不破坏既有 Darcula 单测断言。
- [x] **以程序化方式构建完整覆盖的 `syntect::highlighting::Theme` 并按需缓存**：
  - 在 `crates/jbgit-tui/src/syntax.rs` 中实现 `build_syntect_theme(palette: &SyntaxPalette) -> Theme`（或在内部按 `SyntaxPalette` 值缓存在线程安全缓存中，避免每次任务重复解析 XML/ScopeSelector）；
  - 为上述全部 TextMate scope 组配置精准的 `ScopeSelectors`（覆盖 JSX/TSX、TypeScript、JavaScript、HTML/CSS/SCSS、Vue/Svelte、JSON/YAML/TOML、Markdown、Rust、Python、Go、Java/Kotlin、Shell 等）；
  - 保持 `SyntaxSet` 全局 `OnceLock` 单例只加载一次，仅将轻量的 `Arc<Theme>`（或 `SyntaxPalette`）与各高亮管线解耦：
    - `SyntaxJob` / `HighlightedDiff` / `HighlightedFile` 接收当前生效的 `SyntaxPalette`（默认方法继续兼容测试中的 Darcula 默认值）；
    - `highlight_single_line` 接收 `&SyntaxPalette`（或将其哈希/指纹纳入线程局部 LRU 缓存键），确保冲突合并器与 Patch 视图也跟随主题配色且不命中过期颜色。
- [x] **文档同步**：
  - 在 `docs/manual.md` 主题定制章节补充 `[syntax]` 配置字段说明与示例。

---

## 3. 验收标准与回归测试

- **TSX / JSON / TOML / Markdown Scope 着色测试（`crates/jbgit-tui/src/syntax.rs`）**：
  - 针对一段 TSX 代码（`interface Props { label: string }`, `export const Btn = ({ label }: Props) => <button className="primary">{label}</button>;`），断言关键字（`interface`/`export`/`const`）、类型（`Props`/`string`）、JSX 标签（`button`）、JSX 属性（`className`）与字符串（`"primary"`）分别命中各自预期的非默认颜色，不再退化为普通前景灰；
  - 针对 `Cargo.toml`（`[package]`、`name = "jbgit"`）与 `package.json`（`"dependencies": { "react": "^19.0.0" }`），断言节名/键名与字符串值有明确颜色区分；
  - 针对 Markdown（`# Heading`、`` `code` ``、`[link](https://example.com)`），断言标题与代码/链接有对应着色与样式。
- **多主题与配置兼容测试**：
  - 分别使用 `Darcula`、`CatppuccinMocha`、`GruvboxDark` 三套内置主题高亮同一段 Rust 与 TSX 代码，断言输出 `SyntaxToken.fg` 随主题切换且与各主题 TOML 中的 `[syntax]` 色值匹配；
  - 加载一份不含 `[syntax]` 节的旧格式 `theme.toml`，验证解析无报错并平滑回退至当前 flavor 默认语法色；
  - 在 `theme.toml` 中仅覆写 `[syntax] tag = "#FF00AA"`，验证仅标签色生效而其余 token 保留 flavor 默认色。
- **全量检查**：
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo clippy -p jbgit-tui --features graphics-protocol --all-targets -- -D warnings`
  - `cargo test --workspace`

## Comments

- **2026-12-09**：针对 `DARCULA_TM_THEME` 仅 7 组 scope 导致 TSX 标签/属性与配置文件键名退化为灰白色，以及语法色未随 `ThemeFlavor` 切换的问题创建本 P1 工单。
- **2026-12-09（实施记录）**：
  - 在 `crates/jbgit-tui/src/config/theme_config.rs` 新增可选 `SyntaxSection`（14 项 `#RRGGBB` 语义色），在三套内置预设 `darcula.toml` / `catppuccin-mocha.toml` / `gruvbox-dark.toml` 补齐 `[syntax]` 节，在 `ThemePalette` 挂载强类型 `SyntaxPalette`（未显式指定 `[syntax].foreground` 时回落至 `palette.fg_primary`）。
  - 在 `crates/jbgit-tui/src/syntax.rs` 实现 `build_syntect_theme(&SyntaxPalette)` 与按 `SyntaxPalette` 键控的 `Arc<Theme>` 缓存，覆盖 JSX/TSX 标签与属性、类/接口/React 组件、JSON/YAML/TOML 键名与节名（含实测 TOML `entity.name.table` 与 `entity.name.tag.toml`）、装饰器/注解/宏、转义/正则与 Markdown `markup.*`。
  - 打通 `SyntaxJob`（在 `execute_effects_with_host` 统一绑定 `state.theme.syntax`）、`HighlightedDiff`、`HighlightedFile` 以及 `highlight_single_line`（LRU 缓存键纳入 `SyntaxPalette`，冲突合并器与 Patch 视图均跟随主题）。
  - 同步更新 `docs/manual.md`，补充 TSX/TOML/JSON/Markdown scope 单测、三主题切换与旧配置兼容/局部覆写单测，全量 clippy 与 `cargo test --workspace` 通过。
