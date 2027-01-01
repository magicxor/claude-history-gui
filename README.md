# claude-history-gui

A cross-platform desktop app (Windows, macOS, Linux) for browsing, searching and resuming your
**Claude Code, Codex, Copilot, Pi and OMP conversation history**. It is a GUI port of the terminal app
[claude-history](https://github.com/raine/claude-history) and aims to cover every feature of the original,
built on [gpui-kit](https://crates.io/crates/gpui-kit) (GPUI) and a UI-agnostic core (`crates/core`).

![Conversation viewer, dark theme](docs/screenshots/viewer-dark.png)

## Credits and license

* The original **claude-history** is by [Raine](https://github.com/raine/claude-history), MIT licensed.
  `crates/core` is derived from it (v0.1.76, synced through v0.1.80; see `crates/core/README.md`); its license text is in
  [`crates/core/LICENSE-MIT`](crates/core/LICENSE-MIT) and that crate is distributed under the same MIT terms.
* The rest of the repository (the GUI crate, tools, docs) is under the repository [`LICENSE`](LICENSE)
  (the Unlicense).

## Screenshots

All screenshots show a synthetic fixture corpus (`crates/gui/tests/fixtures/qa-home`), not real conversations.

| | |
|---|---|
| ![Viewer, light theme](docs/screenshots/viewer-light.png) | ![Search as you type, dark theme](docs/screenshots/list-search-dark.png) |
| Conversation viewer, light theme | List search with highlighted matches |
| ![Deep search, light theme](docs/screenshots/deep-search-light.png) | |
| Deep search (agent protocol) with evidence cards | |

## Features

**Conversation list**
* Claude Code, Codex, GitHub Copilot CLI, Pi and OMP conversations in one virtualized list, listed and searched from an on-disk index that is
  kept up to date in the background (reading only the conversation files that changed, at start, on refresh and
  after a rename or delete): the newest ones are shown at once and the full history is never loaded into memory
  for the list. The first run indexes the history in the background, newest first.
* Codex threads (`~/.codex` or `CODEX_HOME`, archived and compressed sessions included, titles from Codex's state
  database) are listed and searched too, marked `CX`. Automated `codex exec` runs and subagent threads stay out of
  the list and of Deep search unless you ask for them: Ctrl+G (View > Show automated and subagent conversations,
  `[keys] all_kinds`) or `--all-kinds` lists them, tagged `auto` or `sub`, and Deep search's **Include exec and
  subagent runs** searches them. They are never embedded, so semantic search does not find them. They open in the viewer
  (a forked thread shows the history it continues from, then a `Fork` marker where its own records begin), resume
  and fork through the Codex CLI and delete through `codex delete`; they cannot be renamed, and a thread whose current rollout Codex no longer
  has is read-only.
* GitHub Copilot CLI sessions (`~/.copilot` or `COPILOT_HOME`, the `session-state/<session-id>/events.jsonl` logs
  with their `workspace.yaml` titles; sessions written by the CLI, VS Code or JetBrains alike) are listed and searched
  too, marked `CP`. This source is a fork addition: the original claude-history does not read Copilot sessions. They
  open in the viewer with messages, reasoning, tool calls and results; subagent work Copilot records inline shows as
  subagent messages (`↳ <agent name>`), hidden until subagents are shown and left out of the list's text and
  previews. They can be resumed; they cannot be forked, renamed or deleted.
* Claude Code's subagent transcripts and `/btw` side questions (kept beside their session, in
  `<session-id>/subagents/`) are indexed too. A `/btw` fork is listed and searched as a conversation of its own,
  tagged `fork`, with your question as its first message; the question is also searchable in the session you asked
  it in. Subagents stay out of the list, Deep search and semantic search like Codex subagents (Ctrl+G or
  `--all-kinds` lists them, tagged `sub`). Claude Code's internal helper agents (prompt suggestions, compaction) are
  skipped.
* Search as you type. **Lexical** search (with highlighted matches and a literal mode for quoted text) or
  **semantic** search (local embedding model, snowflake-arctic-embed-xs, about 90 MB, downloaded automatically; conversations
  are embedded in the background, and a search answers from those embedded so far, or lexically while none of them matches).
  Ctrl+T toggles the mode. Letter case never matters in the app's searches: `MAX_TOKENS` and `"Max_Tokens"` find
  `max_tokens`.
* While you search, the selected result opens in the viewer at the match: scrolled to a line that matches the query
  (for a semantic result, the passage its row shows), with that message marked and the query's matches
  highlighted. Typing more moves it to the new match.
* **You only** (Alt+U, View > Search only your own messages, `[keys] user_only`): lexical search matches only what
  you typed. A conversation is found only when every word and quoted phrase of the query occurs in your own
  messages; assistant replies, tool calls and output, injected context such as system reminders and hook output,
  history a Codex thread inherits from the thread it forked, prompts written for a subagent, and the title,
  summary and project name don't count, and snippets come from your messages too. Semantic search ignores it (the
  footer says `you only: not in semantic`). The query and selection stay when you toggle it. In Deep search,
  **Only my messages** (`agent search --user-only`) does the same; its semantic and hybrid modes search lexically
  instead.
* Scope **All** or **Workspace** (project folder; on Windows the match ignores letter case, so `C:\Users\Foo\myproject` also finds `C:\Users\Foo\MyProject`), a workspace picker with recent folders, a time filter
  (`--since`/`--before` grammar such as `2d`, `1d6h`, `6mo`, `2026-07-20`), excluded projects and working
  directories. A conversation belongs to the workspace when it was started there (or in one of its worktrees), or
  when any working directory it recorded is that folder or a folder below it: a session started in `~/code` that
  moved into `~/code/repo` is in `~/code/repo`'s scope, and a workspace at `~/code` takes in the sessions of every
  repo below it. Folders match whole path components (`~/code/repo` does not include `~/code/repo-old`). This holds
  for Claude Code, Pi, OMP, Codex and Copilot, in the list, Deep search's Workspace scope and the Tools. While the scope is
  on, the search prompt shows the folder (`~/code/repo ❯`, cut from the start when it is long).
* Paste a session UUID to jump to that conversation. Preview shows the first or last messages.
* Row context menu, F5/Ctrl+L refresh, command palette (Ctrl+Shift+P or F10) with every menu command.

**Viewer**
* Native rendering of messages, markdown, tables and syntax-highlighted code; text selection and copy.
* Tool display modes **Off / Summary / Calls / Truncated / Full** (Off shows only the conversation text: messages
  that hold only tool calls or results disappear and message navigation skips them; Summary condenses a run of
  tool calls into a sentence such as "Ran 5 shell commands"; Calls lists each call on one line, such as
  `Bash: cargo test`, without its result; a click on a summary row expands that group into its calls and results,
  a click on a calls row just that call and its result), thinking and subagent blocks, timestamps, tool outputs.
* Search within the conversation (Ctrl+F, F3 / Shift+F3; see the agent panel), message navigation, outline, per-message copy, focus-viewer mode.
* Subagents and forks: the header of a session names its subagents and `/btw` forks (`s` or a click picks one to
  open), and the header of a subagent or fork names the session it came from (Shift+P or a click opens it), for
  Codex subagent threads too. Esc and `q` walk back through the conversations opened this way before they
  return to the list; opening a conversation from the list starts over.
* Single-file mode: open any `.jsonl` transcript (`FILE`, `--render FILE`, File > Open JSONL file).

**Deep search and the agent protocol**
* A **Deep search** tab runs every `agent search` option (lexical, semantic, exact, hybrid; flat or grouped
  results) with evidence cards, open-at-hit and cancel.
* A viewer **agent panel** with **Within** (Ctrl+F: search inside the open conversation), **Outline** and **Read**
  (message ranges). Within searches while you type in the Lexical (all your words in one message) and Exact modes,
  finds and highlights every match and steps through them with F3 / Shift+F3; Semantic and Hybrid run on Enter and
  update their results while the conversation is being indexed.
  Every result can show its text in the agent protocol, as the CLI prints it.
* The same protocol runs headless as `claude-history-gui agent ...`.

**Session actions**
* **Resume** and **Fork** in a new terminal window (Windows Terminal or console, Terminal.app or osascript,
  common Linux emulators, or your own template). Resuming into another workspace offers to copy the conversation
  into that project first. Each agent can start through your own command or wrapper (`[resume] command`, below).
* **Rename** (custom title), **Delete** (every copy of the session with its subagent transcripts, keeping its
  `/btw` forks, which stay listed on their own; with a confirmation that lists the files),
  **Export** (ledger, plain text, Markdown, raw JSONL), **Copy** (conversation in the same formats, message,
  path, session ID), reveal in the file manager.
* Codex threads: Resume runs `codex resume <thread-id>` and Fork `codex fork <thread-id>` in the thread's
  working directory, with `CODEX_HOME` set to the thread's home; Delete runs `codex delete --force <thread-id>`
  after the usual confirmation (it removes every rollout of the thread). Rename is not supported, and a thread
  whose current rollout, as recorded by Codex, no longer exists allows no action. Arguments for every Codex
  resume and fork go in `[resume.codex] default_args` (for example `["--yolo"]`, giving `codex --yolo resume
  <thread-id>`); `[resume] default_args` are Claude's only.
* Copilot sessions: Resume runs `copilot --resume=<session-id>` in the session's project directory, with
  `COPILOT_HOME` set to the home that holds the session. Fork, Rename and Delete are not offered (the Copilot CLI
  has no fork flag and no delete command): the menu items are disabled and the keys show `Forking CP sessions is not
  supported` and the like. Arguments for every Copilot resume go in `[resume.copilot] default_args` (for example
  `["--allow-all-tools"]`, giving `copilot --allow-all-tools --resume=<session-id>`).
* Claude subagents and `/btw` forks: Resume resumes the session they belong to (refused once that session is
  gone), Delete removes only the subagent's or fork's transcript and its `.meta.json`, and Fork and Rename are not
  supported.

**Tools menu**
Delete empty transcripts, generate or clear the semantic cache, debug search and semantic debug search, debug
log, show the projects directory, delete a conversation by session ID, check for updates, Settings.

**Settings and themes**
* Themes: follow the system, Light or Dark (View > Theme, Settings, palette).
* A Settings dialog (General, Display, Search, Keys, Resume, Agent) that edits `gui.toml` only; every field shows
  where its value comes from. Resume, Fork, Rename, Delete, Refresh, Show automated and subagent
  conversations and Search only your own messages keys are rebindable; Delete has none until you set one.
* Window layout, workspace and view defaults are remembered between runs.

The full parity checklist with one row per upstream behavior is in [`docs/FEATURES.md`](docs/FEATURES.md).

## Installation

Download the artifact for your system from the GitHub release:

| System | File | Notes |
|---|---|---|
| Windows x86_64 | `claude-history-gui-v<version>-windows-x86_64.zip` | unzip and run `claude-history-gui.exe`; the Visual C++ runtime DLLs are inside |
| macOS (Apple silicon) | `claude-history-gui-v<version>-macos-aarch64.zip` | unzip, then right-click **Claude History.app** > Open the first time (ad-hoc signed, not notarized) |
| Linux x86_64 | `claude-history-gui-v<version>-linux-x86_64.tar.gz` | needs a Vulkan driver and an X11 or Wayland session; includes a `.desktop` file and icon |

Each file has a `.sha256` next to it. Intel Macs are not built in v1. On Linux, save/open dialogs need the
xdg-desktop-portal FileChooser (without it Export offers "Export to Downloads").

## Building from source

Requirements: the Rust toolchain pinned in `rust-toolchain.toml` (1.100.1, with rustfmt and clippy; `rustup`
installs it automatically).

```sh
cargo build -p claude-history-gui --release
```

**Windows (MSVC)**
* MSVC toolchain with the Visual Studio 2022 *Desktop development with C++* workload, the Windows SDK and CMake.
* The first build needs network access: `ort-sys` downloads the static ONNX Runtime (cached in
  `%LOCALAPPDATA%\ort.pyke.io`). Never enable `+crt-static` (it fails with LNK2038).
* The build scripts of both crates set the 8 MB main-thread stack (`/STACK:8000000`), and `.cargo/config.toml`
  sets `RUST_MIN_STACK` (8 MiB) for test threads. The project sets no rustflags, so a `[build] rustflags` in your
  user cargo config applies to it (never put `+crt-static` there).
* DirectML is delay-loaded (`build.rs`), so the exe starts on systems without it. The exe needs the VC++
  2015-2022 x64 runtime; the release zip ships the four DLLs next to the exe.
* The release exe is a Windows GUI program that attaches to the parent console when it has output to print
  (see [Windows console output](#windows-console-output)).

**Linux** (Debian/Ubuntu package names, as used by CI)

```sh
sudo apt-get install -y gcc g++ clang libfontconfig-dev libwayland-dev libxkbcommon-x11-dev \
    libx11-xcb-dev libssl-dev libzstd-dev libvulkan1 mesa-vulkan-drivers
```

**macOS (arm64)**: Xcode command line tools. Release builds use `--features release-dynamic-ort` and load the
bundled ONNX Runtime from `<exe dir>/lib` (the macOS and Linux release jobs download it).

## Usage

```text
claude-history-gui [OPTIONS] [FILE]
claude-history-gui delete-empty [--local|--all] [--yes]
claude-history-gui update
claude-history-gui agent <search|within|read|outline> ...
claude-history-gui help [COMMAND]...
```

`claude-history-gui --help` prints the authoritative list. Usage errors exit 2, runtime errors exit 1, a
cancelled picker exits 0.

| Option | Meaning |
|---|---|
| `[FILE]` | open a JSONL transcript in a viewer window |
| `-w, --workspace <DIR>` | workspace folder (workspace filter, resume and fork) |
| `-L, --local` | workspace is the current directory; start with the workspace filter on |
| `--all-kinds` | also list automated (Codex exec) and subagent conversations |
| `--since <WHEN>`, `--after <WHEN>` | only conversations this recent (`2d`, `1d6h`, `6mo`, `2026-07-20`) |
| `--before <WHEN>` | only conversations older than this |
| `--first` / `-l, --last` | preview first / last messages (default last) |
| `-t, --show-tools` / `--no-tools` | start the viewer with tools in full / off |
| `--show-thinking` / `--hide-thinking` | show / hide thinking blocks and subagent internals |
| `--semantic` / `--lexical` | start the list in semantic / lexical mode |
| `-p, --show-path` | picker mode: print the selected conversation's path and exit |
| `-i, --show-id` | picker mode: print its session id and exit |
| `-c, --resume` | picker mode: resume the selected conversation; `--fork-session` forks instead |
| `--plain` | picker mode: print plain text instead of ledger formatting |
| `-d, --show-dir` | print the conversation directory path and exit |
| `--render <FILE>` | render a JSONL file in ledger format to stdout and exit |
| `--delete <SESSION_ID>` | open the delete-by-session-ID dialog (asks for confirmation) |
| `--debug-search <QUERY>` | open the debug search dialog for a query |
| `--debug [<LEVEL>]` | debug output on stderr (`debug`, `info`, `warn`, `error`) |
| `--pager`, `--no-pager`, `--no-color` | accepted for compatibility, no effect |
| `-h, --help`, `-V, --version` | help, version |

Picker mode (`--show-path`, `--show-id`, `--resume`): the list shows a banner; Ctrl+O or the **Select** button
prints the choice (or resumes) and exits, Esc on an empty query exits without output. Without those flags,
Ctrl+O prints the conversation (ledger or, with `--plain`, plain text) when stdout is redirected, and asks
first when stdout is a terminal.

`--render FILE` and `--show-dir` print without opening a window when stdout is redirected (otherwise
`--render` opens a viewer window and `--show-dir` shows a toast). `delete-empty` and `update` open their dialogs;
`--yes` is ignored because every deletion is confirmed in the UI. Some hidden upstream flags
(`--semantic-search`, `--debug-semantic-search`, `--generate-semantic-cache`, `--clear-semantic-cache`,
`--global`) are accepted too. `--dump-semantic-turns PATH` (hidden, for embedding benchmarks) writes every
conversation's semantic turns as JSON lines to PATH without opening a window.

### Agent subcommand (headless)

`claude-history-gui agent search|within|read|outline ...` speaks the same protocol as the original CLI's
`claude-history agent ...` (same output and exit codes, no window). One rule differs from the searches in the app, for
compatibility with the original CLI: a quoted phrase, the phrase of `--exact` or a word with `_` that contains a capital
letter matches that exact letter case only (`"max_tokens"` finds `MAX_TOKENS`, `"MAX_TOKENS"` does not find
`max_tokens`).

| Command | Arguments | Options |
|---|---|---|
| `agent search` | `<QUERY>` | `--top`, `--budget`, `--no-budget`, `--flat`, `--hits-per-conv`, `--all-hits`, `--local`, `--all`, `--all-kinds`, `--user-only`, `--mode <lexical\|semantic\|exact\|hybrid>` (or `--lexical`, `--semantic`, `--exact`, `--hybrid`), `--since`, `--after`, `--before` |
| `agent within` | `<CONVERSATION> <QUERY>` | `--top`, `--budget`, `--no-budget`, mode options |
| `agent read` | `<REFS>...` (`ch_` handle, UUID or filename, optionally `:mN..mM`) | `--anchor`, `--focus`, `--lines`, `--match`, `--context`, `--budget`, `--no-budget`, `--tools`, `--tool-results`, `--thinking`, `--subagents` |
| `agent outline` | `<CONVERSATION>` | `--budget`, `--no-budget`, `--tools`, `--tool-results`, `--thinking`, `--subagents` |

`agent search` leaves automated (Codex exec) and subagent conversations out unless `--all-kinds` is given, and
conversations under a `[tui] exclude_paths` prefix or in a `[tui] exclude_projects` project (by name; `repo` also
covers `repo/<worktree>`) out always; `agent read`, `outline` and `within` resolve their refs
either way. `agent search --user-only` takes hits from your own messages only (semantic and hybrid modes search
lexically instead and say so in a warning).
`claude-history-gui agent <command> --help` lists the exact options. The companion Claude Code skill of the
original project calls `claude-history agent ...`. **This repository installs nothing** and never writes to
`.claude/skills`. To let that skill use the GUI binary, make `claude-history` resolve to it yourself:

```sh
# macOS / Linux (shell profile)
alias claude-history='claude-history-gui'
# or a symlink on PATH:  ln -s "$(command -v claude-history-gui)" ~/.local/bin/claude-history
```

```bat
:: Windows: a claude-history.cmd shim on PATH
@claude-history-gui.exe %*
```

### Semantic search

This section is about the GUI's search box and the `--generate-semantic-cache` flag, not the agent subcommand above.

Semantic search finds conversations by meaning, so `fix flaky reconnect after laptop sleep` can find a
conversation that never uses those exact words. Results blend meaning with keyword matches and show the passage
that matched best. It runs entirely on your machine. When the embedding model,
[snowflake-arctic-embed-xs](https://huggingface.co/Snowflake/snowflake-arctic-embed-xs) (about 90 MB), is missing, the app downloads it
to `~/.cache/claude-history-gui/semantic/fastembed`, with the progress at the bottom of the list. Without a connection it tries again
later; everything else works meanwhile.

**Indexing.** Each conversation has to be embedded before semantic search can find it. Embedding never blocks you:

* While the app is open, new conversations are embedded in the background, whatever the search mode, newest first,
  at low priority on half the CPU cores. Startup, the list and keyword search never wait for it. This covers the
  dialogue (and a short overview of each conversation), not thinking or tool calls and their output.
* Semantic searches answer right away from the conversations embedded so far. The footer shows `sem indexing` with
  progress, and the results refresh when it finishes.
* If nothing embedded matches yet, exact keyword matches are shown instead.
* To turn this off, use Settings > Search > Index in the background (`[gui] background_indexing = false` in
  `gui.toml`). The model is then downloaded, and conversations are embedded, when you first search semantically.

**Very large histories.** The index holds 40,000 passages (a passage is up to 2,400 characters of a conversation). A
larger history is covered from the newest conversation backwards, and each new conversation displaces the oldest one.
Semantic mode then shows an icon beside the count that says how many conversations are left out; Lexical mode finds
them. Another 10,000 passages are kept for the tool output and thinking of conversations you search in the Within tab.

Background embedding only runs while the app is open. To embed everything at once, use Tools > Generate semantic
cache (or start with `--generate-semantic-cache`, which opens that dialog). Run it again any time; it only embeds
what is new. After an update that changes the embedding model, the history is re-embedded in the background and the
old model download is removed. Codex exec runs and subagent transcripts are never embedded, so only keyword search
finds them.

**Exact text.** Quoted text works in semantic mode too: `deployment "DEPLOYMENT_TOKEN"` finds conversations about
deployment whose matching passage also contains `DEPLOYMENT_TOKEN`, in any letter case. A query that is only quoted text
returns exact matches, newest first.

**Deep search.** Its semantic and hybrid modes rank what is already embedded and never start embedding themselves,
so indexing never slows a search down. Run Generate semantic cache first to make sure that everything the index has
room for is covered.

**Within one conversation.** Semantic and Hybrid in the Within tab also search thinking, tool calls and results, and
subagents, which are embedded when you search the conversation: what is found so far shows at once and the results
update until everything is indexed. You can cancel at any time; what was embedded is kept. (The headless `agent within`
embeds at most 32 missing passages per call.)

**Switching modes.** Ctrl+T toggles between lexical and semantic search in the list.

### Windows console output

The release exe is a Windows GUI program. Started from `cmd.exe` or PowerShell it attaches to the parent console
to print `--help`, `--version`, errors and the headless commands. `cmd.exe` does not wait for GUI programs, so
in scripts redirect the output or use `start /wait`:

```bat
claude-history-gui --help > help.txt
for /f %i in ('claude-history-gui --show-id') do echo %i
```

## Keyboard shortcuts

Generated from the keymap tables in `crates/gui/src/keymap.rs`. "Ctrl" is Cmd on macOS where the key is written
`Ctrl/Cmd`. F1 (or `?` when not typing) shows the live list in the app; the keys are also in the menus and the
command palette.

**Application**

| Keys | Action |
|---|---|
| Ctrl/Cmd+Q | Quit |
| Ctrl/Cmd+W | Close window (single-file window only); Alt+F4 closes the active window (Windows/Linux) |
| Ctrl/Cmd+, | Settings |
| F1, `?` (viewer, deep search, agent panel) | Keyboard shortcuts |
| Ctrl/Cmd+Shift+P, F10 | Command palette |
| F6 / Shift+F6 | Next / previous region |
| Ctrl/Cmd+Shift+O | Open JSONL file |
| Ctrl/Cmd+Shift+W | Choose workspace |
| Ctrl/Cmd+1 / 2 / 3 | Focus conversations / deep search / viewer |
| Ctrl/Cmd+Shift+F | Find in all conversations (deep search) |
| Ctrl/Cmd+Shift+B | Focus viewer mode (hide or show the list) |
| F5 | Refresh |
| Ctrl/Cmd+C | Copy (input selection, else viewer text selection) |
| Ctrl/Cmd+A | Select all transcript text (viewer) |
| Ctrl+S | Semantic result details |
| Ctrl/Cmd+Shift+R | Reveal in file manager |
| Ctrl/Cmd+F, Ctrl/Cmd+Shift+I | Search within conversation (agent panel) |
| F3 / Shift+F3 (Cmd+G / Cmd+Shift+G on macOS) | Next / previous match within the conversation |
| Ctrl/Cmd+Shift+M | Read range (agent panel) |
| Ctrl/Cmd+Shift+L | Debug log |

**Conversation list**

| Keys | Action |
|---|---|
| Up / Down, Ctrl+P / Ctrl+N | Previous / next conversation |
| PageUp / PageDown, Ctrl+D | Page up / page down, half page down |
| Home / End | First / last |
| Enter | Open (focus the viewer) |
| Ctrl+O | Select and exit (picker) or print and exit |
| Esc | Clear the query (picker mode with an empty query: exit) |
| Tab | Toggle scope All / Workspace (needs a workspace) |
| Ctrl+T | Toggle Lexical / Semantic |
| Shift+F10, Menu | Row context menu |
| Ctrl+R / Alt+R / F2 / Ctrl+L | Resume / Fork / Rename / Refresh (rebindable) |
| (no key) | Delete: context menu, Session menu or command palette; a key can be set (below) |
| Ctrl+G | Show / hide automated and subagent conversations (rebindable) |
| Alt+U | Search only your own messages, or everything again (rebindable; lexical search) |
| Ctrl+E, Ctrl+B, Alt+B, Alt+F, Ctrl+K, Ctrl+U, Ctrl+W | Emacs-style editing in the search field |

**Viewer**

| Keys | Action |
|---|---|
| j / Down, k / Up | Scroll line down / up |
| d / Ctrl+D, u / Ctrl+U | Half page down / up |
| PageDown / PageUp | Page down / up |
| g / Home, Shift+G / End | Top / bottom |
| Shift+J or `]`, Shift+K or `[` | Next / previous message |
| t | Cycle tool display (Off, Summary, Calls, Truncated, Full) |
| Shift+T | Toggle thinking and subagents |
| i | Toggle timestamps |
| x | Toggle tool outputs |
| e | Export |
| y | Copy the focused message, else the copy menu |
| Shift+Y / Shift+I | Copy path / session ID |
| p | Show file path |
| o | Outline |
| s | Subagents and forks of the session (pick one to open; main window) |
| Shift+P | Open the parent conversation of a subagent or fork (main window) |
| Esc | Unwind: leave message navigation, clear the search within the conversation, then back to the conversation this one was opened from (`s`, Shift+P), else to the list |
| q | Back to the conversation this one was opened from, else to the list |
| Ctrl+R / Alt+R / F2 / Ctrl+L | Resume / Fork / Rename / Refresh (rebindable; not in single-file windows) |
| (no key) | Delete: `⋯` menu, Session menu or command palette; a key can be set (below; not in single-file windows) |

**Deep search, agent panel and dialogs**

| Keys | Action |
|---|---|
| Enter | Run the search (query field) |
| Down / Up | Next / previous hit (results) |
| Enter, Ctrl/Cmd+Enter | Open the hit (Ctrl/Cmd+Enter also focuses the viewer) |
| Esc | Cancel a running search, clear the query, then return to Conversations |
| Enter | Within: next match (Lexical, Exact) or run the search (Semantic, Hybrid) |
| Down or j / Up or k, Enter | Agent panel rows: move, reveal |
| Esc | Agent panel: clear input, cancel, focus transcript |
| y / n | Confirm / cancel in destructive confirmations (Enter does not confirm) |
| 1 - 4, j / k, Enter, Esc | Export menu: pick a format |
| j / k, Enter, Esc, q or s | Subagents and forks: pick one to open |
| Ctrl+U | Clear the rename field |

The seven rebindable keys come from `[keys]` in `gui.toml` or `config.toml` (`resume`, `fork`, `rename`,
`delete`, `refresh`, `all_kinds`, `user_only`; syntax such as `ctrl+r`, `f2`). Ctrl+C, Ctrl+V, Ctrl+A, Ctrl+Z, Ctrl+Y and Ctrl+W are rejected as reserved for
clipboard and editing, so the CLI's default `user_only = "ctrl+v"` is not used here: the GUI's default is Alt+U.
Fork is Alt+R, not the CLI's Ctrl+F, which searches within the conversation; a configuration that puts Fork (or
another action) on Ctrl+F still wins in the list and the transcript, and the app says so once.
Delete has no key by default, not the CLI's Ctrl+X, which only cuts text here. Set one in Settings > Keys or with
`delete = "ctrl+x"`; a `delete` key in `config.toml` works too. `delete = "none"` in `gui.toml` (type `none` in
Settings > Keys) turns the key of `config.toml` off for the GUI. Only `gui.toml` may say `none`: the CLI cannot read
it, so it is rejected in `config.toml`.
Ctrl+W deletes a word in text fields and never closes a window.

## Configuration and data

| File or directory | Purpose |
|---|---|
| `~/.config/claude-history/config.toml` | the original CLI's settings; **read only** here, shared with the CLI |
| `~/.config/claude-history/gui.toml` | the GUI's settings: a `[gui]` table plus overrides of `[display]`, `[resume]`, `[keys]`, `[tui]`, `[search]`, `[agent]`; written only by the Settings dialog (changed keys only, comments kept) |
| `~/.local/state/claude-history-gui/state.json` | window bounds, pane widths, last workspace and recent folders, view defaults, search modes and sort orders |
| `~/.local/state/claude-history-gui/debug.log` | debug log |
| `~/.cache/claude-history-gui/` | the list's index (`v3/roots-<hash>/`: the cards and search index the list reads), and the semantic cache and embedding model (the conversation caches of v0.1.1 and earlier are removed after the first index update) |

On Windows `~` is `%USERPROFILE%`. The effective value of a setting is: command-line flag, then `gui.toml`, then
`config.toml`, then (when `[gui] restore_session` is on) the remembered value, then the default. The time filter
is not remembered. An invalid file shows a dialog naming it (Quit / Continue with defaults / Retry / Open file).

`[gui]` keys in `gui.toml`: `theme` (`system`, `light`, `dark`), `terminal` (`auto`, `wt`, `cmd`, `terminal`,
`osascript`, a Linux emulator name, or a template with `{cwd}`, `{args}`, `{cmd}`), `claude_path`, `pi_path`,
`omp_path`, `codex_path`, `copilot_path`, `default_workspace`, `restore_session`, `background_indexing`. `[resume] default_args` (Claude),
`[resume.codex] default_args` (Codex) and `[resume.copilot] default_args` (Copilot) hold extra arguments for Resume
and Fork.

Resume and Fork run `claude`, `pi`, `omp`, `codex` or `copilot`, and the Codex delete runs `codex`. To start an agent another
way (a mise or nix wrapper, a script that sets environment variables first, a binary with another name), set
`command` for it, in `gui.toml` (Settings > Resume, one word per line) or `config.toml`:

```toml
[resume]
command = "my-claude"                     # Claude Code

[resume.pi]
command = "~/bin/pi-wrapper"

[resume.omp]
command = ["mise", "exec", "--", "omp"]

[resume.codex]
command = ["nix", "run", "nixpkgs#codex", "--"]

[resume.copilot]                          # gui.toml only
command = ["mise", "exec", "--", "copilot"]
default_args = ["--allow-all-tools"]
```

`[resume.copilot]` and `[gui] copilot_path` exist in `gui.toml` only. `config.toml` is shared with the original CLI,
which aborts on keys it does not know, so a `[resume.copilot]` table there is rejected as an unknown field (the error
says the table belongs in `gui.toml`).

A string is one program and is never split on spaces; an array is a program followed by the arguments that always
come first. The agent's own arguments follow (`mise exec -- omp --resume <path>`), and `default_args` come after the
command. The program is a name looked up on `PATH` or a path; `~/` is your home and a relative path is relative to
the folder the app was started from. It must be an executable file, not a shell alias or function, because the agent
is started without a shell: put an alias in a script and set `command` to the script (on Windows a `.cmd` or `.exe`;
`cmd.exe` limits the arguments a `.cmd` can take). For each agent the first that is set applies: `command` in
`gui.toml`, the program path under `[gui]` (`claude_path`, ...), `command` in `config.toml`, the agent's name on
`PATH`. A program that cannot be found is reported, naming it and where it is set, before anything is copied or
started.

`[display] no_tools` sets the viewer's starting tool display: `true` = Off, `false` = Full, unset = Summary (or the
remembered mode). Settings → Display offers Off / Summary / Full; Summary removes the key from `gui.toml`, so a
`config.toml` value or the remembered mode applies again.

`[tui] exclude_projects` hides exact project names from the list, its searches and Deep search (`agent search`) (`repo` also hides `repo/<worktree>`).
`[tui] exclude_paths` hides the conversations whose first recorded working directory starts with a listed prefix, from the
list, its searches and Deep search (`agent search`), for every source. Matching is literal and case-sensitive (case-insensitive on
Windows, where paths differing only in case are the same directory): `/tmp/`
matches `/tmp/eval-123` but not `/tmp` or `/tmp-other`; nothing is resolved or expanded (`~`, variables, globs), empty
entries are ignored, and a conversation without a recorded working directory stays listed. On Windows write the prefix
as Claude Code records it, in a TOML literal string: `exclude_paths = ['C:\Users\me\AppData\Local\Temp\']`. Excluded
conversations stay on disk: a pasted session ID or a file path still opens them, and `agent read`, `outline` and
`within` still read them. Both lists can also be edited in Settings → Search and apply at once.

**Environment variables**
* `CLAUDE_CONFIG_DIR`: Claude data directory (must be absolute; default `~/.claude`).
* `PI_CODING_AGENT_DIR`, `PI_CODING_AGENT_SESSION_DIR`, `PI_CONFIG_DIR`, `PI_PROFILE`: Pi session locations.
* `OMP_PROFILE`: OMP profile; `XDG_DATA_HOME` is honored for Pi/OMP data.
* `CODEX_HOME`: the Codex home (default `~/.codex`); `CODEX_SQLITE_HOME`: where Codex keeps its state database
  when the home's `config.toml` sets no `sqlite_home` (default: the home).
* `COPILOT_HOME`: the GitHub Copilot CLI home (default `~/.copilot`; empty counts as unset); its sessions are
  `<home>/session-state/<session-id>/events.jsonl`.
  Relative values of the Pi, OMP, Codex and Copilot variables resolve against the directory the app was started in.
* `TERMINAL`: preferred terminal emulator on Linux. `PATH`/`PATHEXT` locate `claude`, `pi`, `omp`, `codex` and `copilot`.
* Development only: `CHG_ALLOW_REAL_HOME`, `CHG_ALLOW_REAL_LAUNCH` (see below).

## Safety

The app reads your Claude Code, Pi, OMP, Codex and Copilot history (Codex's state database is opened read-only;
Copilot's `session-state` is only read, no Copilot session is ever written or deleted) and writes
to it only through these actions, each of which names the conversation and asks for confirmation:

* **Rename**: writes the custom title into the conversation.
* **Delete**: removes the session's files from disk (every copy across projects, and the Pi/OMP artifacts
  folder); the dialog lists them and cannot be undone. Delete by session ID uses the same plan. A Codex thread
  is deleted by Codex itself: `codex delete --force <thread-id>`, which removes every rollout of the thread
  (listed in the dialog) and its state.
* **Delete empty transcripts**: Claude Code transcripts with no messages, listed first; files modified in the
  last 10 minutes are excluded by default. Pi and OMP conversations are never touched.
* **Cross-project copy** for Resume/Fork into another workspace: copies the session into that project's folder
  in `~/.claude/projects`, listing every file and any existing target that would be overwritten.

Export asks before replacing an existing file. Resume and Fork only open a terminal running `claude`, `pi`,
`omp`, `codex` or `copilot`. `config.toml` is never written; the GUI keeps its own settings, state and caches in separate
files.

## Development

Workspace layout (`Cargo.toml` members):

* `crates/core` (`claude-history-core`): loading, parsing, search, semantic index, agent protocol, resume
  planning, export, settings and the command-line parser; no GUI dependencies. See
  [`crates/core/README.md`](crates/core/README.md).
* `crates/gui` (`claude-history-gui`): the gpui-kit application (library plus a thin binary), including the QA
  scenario runner behind the `qa` feature.
* `docs/`: [`DESIGN.md`](docs/DESIGN.md) (authoritative spec) and [`FEATURES.md`](docs/FEATURES.md) (parity
  rows), see [`docs/README.md`](docs/README.md). `packaging/` holds the per-OS release assets, `tools/` the CI
  scripts, QA helpers and development helpers (`tools/dev`: seeding a worktree's build, Linux builds in
  Docker; see [`AGENTS.md`](AGENTS.md)).

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p claude-history-gui --all-targets --features qa -- -D warnings
cargo test -p claude-history-core                    # hermetic: no network, no real home
cargo test -p claude-history-core --features hermetic
cargo test -p claude-history-gui
```

Tests never touch your real data: core's `HistoryEnv::from_process_env` panics under test, semantic tests use
fake embedders, and terminal launching is tested on the commands it would spawn.

### The sandbox gate

Debug builds and `--features qa` builds refuse to start (exit 3, `Refusing to run: ...`) unless the home
directory is a QA sandbox: it contains a `.qa-sandbox` marker, is not your real profile directory, and every data
path variable stays inside it (an empty `PI_*` path variable is refused: the app reads it as a relative path), as
do the data folders the app reads wherever the variables move them and the data locations that config files inside
the sandbox name (the Codex `config.toml` `sqlite_home`, the `sessionDir` of Pi's `settings.json`); `COPILOT_HOME`
and the default `~/.copilot` count too. A workspace is
checked whenever it is applied, since Pi also reads `<workspace>/.pi/settings.json`: at startup a refusal exits 3,
a later workspace change is refused with an error toast. A file opened by path (`FILE`, `--render FILE`, Open JSONL
file) may lie anywhere, but a Codex rollout is read through its own Codex home and state database, which must stay
inside the sandbox, and a Copilot `events.jsonl` is read together with its sibling `workspace.yaml`, which must stay
inside the sandbox too: refused at startup with exit 3, from the dialog with an error toast. Set
`CHG_ALLOW_REAL_HOME=1` to use your real history in a debug build (qa builds
never skip the gate). Debug builds also refuse to start a real `claude`, `pi`, `omp`, `codex` or `copilot` from Resume (or a
Codex delete) unless `CHG_ALLOW_REAL_LAUNCH=1`, or `[gui] claude_path/pi_path/omp_path/codex_path/copilot_path`
point at a harmless program inside the sandbox. `-WithCopilot` adds a Copilot session to the sandbox
(`<Dest>\.copilot\session-state`) for the `copilot.qa` scenario.

```powershell
tools\qa\new-sandbox.ps1 -Source crates\gui\tests\fixtures\qa-home -Dest $env:TEMP\chg-sbx
tools\qa\run-gui.ps1 -Sandbox $env:TEMP\chg-sbx -Exe target\debug\claude-history-gui.exe
```

### QA scenarios

`cargo build -p claude-history-gui --features qa --release`, then

```powershell
tools\qa\run-gui.ps1 -Sandbox $env:TEMP\chg-sbx -Exe target\release\claude-history-gui.exe `
    -Scenario crates\gui\qa\scenarios\smoke.qa -Out $env:TEMP\qa-out -Shots
```

The in-process runner drives the app (keys, actions, clicks on `qa_id` elements) with every side effect
recorded; it injects no OS input. `report.txt` / `report.json` land in `-Out`; `-Shots` starts
`tools\qa\qa-shot-watch.ps1` for `shot NAME` steps. The scenario language is documented in
`crates/gui/src/qa/dsl.rs`; the scenarios live in `crates/gui/qa/scenarios/`.

### CI and releases

* `.github/workflows/ci.yml`: format, the safety lint, clippy (also with `qa`), core tests (also `hermetic`), GUI
  tests and a release build on Windows, macOS and Linux.
* `.github/workflows/release.yml`: tag `v<version>` (must equal `crates/gui/Cargo.toml`) or a manual run builds
  the three artifacts after CI; `dry_run` (the default for manual runs) uploads workflow artifacts without a
  release. Release notes are generated by GitHub (pull requests merged since the previous release), preceded by
  the `## v<version>` section of `CHANGELOG.md` if there is one.
* `.github/workflows/qa.yml`: manual, runs every scenario on a Windows runner.
