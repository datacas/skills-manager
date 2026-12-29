<div align="center">

# ⚡ skm

[Español](README.md) · **English**

**All your skills, plugins and MCP servers on a single screen.**

See what you have installed in Claude Code, Codex and OpenCode, what is out of date, and how to update it.

[![CI](https://github.com/datacas/skills-manager/actions/workflows/ci.yml/badge.svg)](https://github.com/datacas/skills-manager/actions/workflows/ci.yml)
[![MIT license](https://img.shields.io/badge/license-MIT-57a5ff)](LICENSE)
![Rust](https://img.shields.io/badge/made%20with-Rust-ff8f5f)
![Linux and macOS](https://img.shields.io/badge/Linux%20%C2%B7%20macOS-5af78e)

<img src="docs/demo.gif" alt="A tour of skm: marking skills, reviewing the plan and opening the help" width="900">

</div>

> The interface and command output are in Spanish for now.

## Why?

Each agent keeps its things in a different place, and each kind is updated with a different command. `skm` brings them together:

- 🔎 **One inventory** of agents, plugins, MCP servers, skills and global npm packages.
- 🚦 **Clear statuses**: what has a new version, what is gone from its source and what is up to date.
- 🧬 **Compares the actual content**: if the skills CLI lock is stale, it computes the git hash of the files on disk.
- 🛟 **No surprises**: it shows the plan before running anything and backs up skills before touching them.
- 🚀 **Fast**: a single binary, with network requests in parallel.

## Installation

With [Rust](https://rustup.rs):

```bash
cargo install --locked --git https://github.com/datacas/skills-manager
```

You can also download the binary of a published version from [Releases](https://github.com/datacas/skills-manager/releases) and check that it was built from this repo:

```bash
gh attestation verify skm-*.tar.gz --repo datacas/skills-manager
```

## The interface

```bash
skm
```

![The Atención (attention) tab, with everything that needs review](docs/atencion.png)

| Key | Action |
|---|---|
| `space` / `a` | mark / mark everything that can be updated |
| `u` / `d` | update / remove |
| `tab` or `1`-`7` | switch tabs |
| `/` | search |
| `r` / `?` | rescan / help |

Actions only affect marked items that are visible in the current view, never those hidden by the filter. Before anything runs, you see the exact commands:

![Update plan before confirming](docs/plan.png)

The full output of each run is saved in `~/.local/state/skm/logs/`.

## Command line

```bash
skm ui                      # force the interface
skm list                    # text inventory (default without a terminal)
skm outdated                # only what needs attention (update / removed / changed)
skm -k skill -a codex       # filters: --kind, --agent, --status, -q text
skm -w                      # details: stable id, source, paths, update command
skm show rea                # one component (number, id or name)
skm --json                  # output for scripts
skm --offline               # inventory only, no network
skm -p ~/www/project        # include the project's skills/MCP servers

skm update                  # interactive picker (space = mark)
skm update find-skills vue  # by name, id or number
skm update --all -n         # show the plan without running it
skm update --all            # everything confirmed except high risk (--risky to include it)

skm rm                      # interactive picker for removal
skm rm brandkit gpt-taste   # remove from all agents
skm rm cc-verify -a claude  # only from Claude (warns if another agent shares the folder)
skm rm rea -n               # show the plan without running it
```

`rm` uses each agent's official command when there is one (`claude mcp remove`, `codex mcp remove`, `claude plugin uninstall`, `codex plugin remove`, `npm uninstall -g`). Skills are deleted as files, links first, and removed from the skills CLI lock. Everything is copied to `~/.local/state/skm/backups/<ts>-remove/` before it is deleted. It does not touch what is managed outside `skm`: anything synced from claude.ai, Codex's built-in skills, OpenCode's MCP servers (it has no `mcp remove`) or MCP servers provided by a plugin. In those cases it tells you what to do by hand.

The `CXO` column shows which agents use the component: **C** Claude Code, **X** Codex, **O** OpenCode, `·` not used.

## Where the data comes from

| Component | Local source | Remote check | Update |
|---|---|---|---|
| Agents | `--version` | npm registry | `claude update`, `npm i -g`, `opencode upgrade` |
| Skills (skills CLI) | `~/.agents/.skill-lock.json` | git tree hash on GitHub, against the lock and, if it differs, against the files on disk | `npx skills update <n> -g -y` (batched) |
| Skills in a git repo | the skill's `.git` | `git ls-remote` | `git pull --ff-only` |
| Skills from claude.ai / built into Codex / from uv tools | `synced` and `.system` paths, `uv tool list` | — | managed by their source |
| Claude plugins | `installed_plugins.json` + `known_marketplaces.json` | remote `marketplace.json` or commit | `claude plugin update` |
| Codex plugins | `config.toml` `[plugins]` + cache | same marketplace as Claude | `codex plugin add` |
| OpenCode plugins | `opencode.json` `plugin` + `plugins/*.js` | npm | — |
| MCP servers | `~/.claude.json`, `config.toml`, `opencode.json`, plugins' `.mcp.json` | npm / PyPI depending on `npx`/`uvx`/`uv tool` | `uv tool upgrade`, `npm i -g`; pinned versions are changed by hand |

## Statuses

| Status | Meaning |
|---|---|
| `update` | confirmed new version |
| `removed` | no longer exists at its source (never updated) |
| `changed` | the marketplace has new commits but no version to compare, or an unregistered skill differs from the one with the same name in a known repo |
| `ok` | up to date |
| `floating` | `npx`/`uvx` without a pinned version |
| `remote` | HTTP MCP server |
| `managed` | managed by another system |
| `untracked` | installed by hand, with no known source |
| `unknown` | could not be checked |

## Security

- Without `--yes` it always asks for confirmation. `-n` only shows the plan and runs nothing.
- Before updating a skill, it makes a copy in `~/.local/state/skm/backups/<ts>/`. The record of the last run is in `~/.local/state/skm/last-update.json`.
- It does not edit configuration files or show secrets: for remote MCP servers it only shows the host.
- The GitHub token (`GITHUB_TOKEN`, `GH_TOKEN` or `gh auth token`) is only sent to `api.github.com`.

The earlier Python prototype is in `legacy/`.

## Contributing

Pull requests are welcome. Before opening one:

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```

To report a vulnerability, follow [SECURITY.md](.github/SECURITY.md).

## License

[MIT](LICENSE)
