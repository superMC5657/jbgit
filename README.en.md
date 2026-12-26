<p align="center">
  <img src="assets/icon.png" width="128" height="128" alt="jbgit logo" />
</p>

<h1 align="center">jbgit</h1>

<p align="center">
  <strong>A terminal Git client inspired by JetBrains IDEs</strong>
  <br />
  <a href="README.md">简体中文</a> · <strong>English</strong>
</p>

<p align="center">
  <a href="https://github.com/superMC5657/jbgit/releases/latest">
    <img src="https://img.shields.io/badge/macOS-arm64-007EC6" alt="Download for macOS arm64" />
  </a>
  <a href="https://github.com/superMC5657/jbgit/releases/latest">
    <img src="https://img.shields.io/badge/Windows-x86__64-007EC6" alt="Download for Windows x86_64" />
  </a>
  <a href="https://github.com/superMC5657/jbgit/releases/latest">
    <img src="https://img.shields.io/badge/Linux-x86__64-007EC6" alt="Download for Linux x86_64" />
  </a>
  <br />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-Apache_2.0-2E8B57" alt="Apache License 2.0" />
  </a>
  <a href="https://discord.gg/PbVTCtCtPe">
    <img src="https://img.shields.io/badge/Discord-join-5865F2?logo=discord&amp;logoColor=white" alt="Join Discord" />
  </a>
  <a href="https://linux.do/">
    <img src="https://img.shields.io/badge/LINUX-DO-FFB003?labelColor=1C1C1E" alt="Visit LINUX DO" />
  </a>
</p>

Use your keyboard or mouse to browse branches, explore the commit graph, review diffs, and stage individual lines. You can also merge, rebase, and resolve conflicts right in the terminal.

[Getting started](#getting-started) · [Stage and commit changes](#stage-and-commit-changes) · [User guide (in Chinese)](docs/manual.md)

[![The Log view with the branch tree, commit graph, and file diff](assets/windows-terminal-log.png)](assets/windows-terminal-log.png)

## Getting started

Download the archive for your platform from [GitHub Releases](https://github.com/superMC5657/jbgit/releases), extract it, and put the `jbgit` executable on your `PATH`. Make sure you can run `git` in your terminal.

<details>
<summary>Install from source (requires Rust 1.91 or later)</summary>

```bash
git clone https://github.com/superMC5657/jbgit.git
cd jbgit
cargo install --locked --path crates/jbgit-tui
```

</details>

**Interface language.** The default setting, `language = "auto"`, selects Simplified Chinese for Chinese locales and English otherwise. To keep the interface in English, set `language = "en-US"` under `[general]` in `jbgit.toml`.

Run `jbgit` from a repository or use `jbgit /path/to/repo` to open a specific repository.

| Default shortcut | Action |
| --- | --- |
| `1` / `2` / `3` / `4` | Switch to Commit, Log, Stash, or Console |
| `Tab` / `Shift+Tab` | Move to the next or previous pane in the current view |
| `.` or right-click | Show available actions for the selected commit, branch, or file |
| `?` | Search for a command or shortcut, then press `Enter` to run the selected command |
| `B` / `O` / `W` | Find a branch, switch repositories, or manage worktrees |
| `Esc` / `q` | Go back one level or quit from the main workspace |

## Browse history and compare revisions

Press `2` to open the Log view. Use `←` and `→` to move between panes.

- **Find a commit.** Press `/` to search by commit message or hash. You can also filter by branch, author, date, or path.
- **Trace a file's history.** Select a file in the changes list. Press `Enter` to see the diff, `h` for file history, or `b` to see who last changed each line.
- **Compare commits.** Mark two commits with `Space`, then press `Ctrl+D` to see the diff. Press `x` to swap the two revisions.

## Stage and commit changes

[![The Commit view with staged files, a commit message, and a file diff](assets/windows-terminal-commit.png)](assets/windows-terminal-commit.png)

1. Press `1` to open the Commit view. Select a file and press `Space` to stage or unstage it.
2. To stage only part of a file, press `Enter` to open the diff, press `v` to start selecting lines, then press `Space` to stage the selection.
3. Press `c` to write a commit message. Press `Ctrl+S` to commit, or `Ctrl+P` to commit and open the push dialog.

## Work with branches and remotes

Press `B`, type a branch name, and press `Enter` to choose an action such as checkout, compare, merge, or rebase.

Use `F` to fetch, `L` to pull, and `P` to preview outgoing commits. If a merge conflict occurs, press `C` to open the conflict resolver.

## Configuration and updates

Open jbgit to create your user configuration and presets. After an upgrade, jbgit fills in missing global settings on startup and saves the previous file as `.bak`. A separate `JBGIT_CONFIG_DIR` inherits omitted settings from lower layers. Template comments are in Chinese. You can translate or remove the descriptions. Updates match TOML tables and keys and preserve your comments and values.

```bash
jbgit --update --check  # Check for updates
jbgit --update          # Install the latest version
```

If icons are missing, press `F12` to switch to Unicode icons. The [user guide (in Chinese)](docs/manual.md) covers themes, Vim and JetBrains keymaps, and custom shortcuts.

## License

[Apache License 2.0](LICENSE)
