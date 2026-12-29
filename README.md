<div align="center">

# ⚡ skm

**Español** · [English](README.en.md)

**Todas tus skills, plugins y servidores MCP, en una sola pantalla.**

Qué tienes instalado en Claude Code, Codex y OpenCode, qué se ha quedado viejo y cómo ponerlo al día.

[![CI](https://github.com/datacas/skills-manager/actions/workflows/ci.yml/badge.svg)](https://github.com/datacas/skills-manager/actions/workflows/ci.yml)
[![Licencia MIT](https://img.shields.io/badge/licencia-MIT-57a5ff)](LICENSE)
![Rust](https://img.shields.io/badge/hecho%20en-Rust-ff8f5f)
![Linux y macOS](https://img.shields.io/badge/Linux%20%C2%B7%20macOS-5af78e)

<img src="docs/demo.gif" alt="Recorrido por skm: marcar skills, revisar el plan y consultar la ayuda" width="900">

</div>

## ¿Por qué?

Cada agente guarda sus cosas en un sitio distinto y cada una se actualiza con un comando diferente. `skm` lo reúne todo:

- 🔎 **Un inventario único** de agentes, plugins, MCP, skills y paquetes npm globales.
- 🚦 **Estados claros**: qué tiene versión nueva, qué ha desaparecido de su origen y qué está al día.
- 🧬 **Compara el contenido real**: si el registro de la skills CLI está anticuado, calcula el hash git de los archivos.
- 🛟 **Sin sustos**: enseña el plan antes de ejecutar y copia las skills antes de tocarlas.
- 🚀 **Rápido**: un solo binario, con las consultas de red en paralelo.

## Instalación

Con [Rust](https://rustup.rs):

```bash
cargo install --locked --git https://github.com/datacas/skills-manager
```

También puedes descargar el binario de una versión publicada en [Releases](https://github.com/datacas/skills-manager/releases) y comprobar que salió de este repo:

```bash
gh attestation verify skm-*.tar.gz --repo datacas/skills-manager
```

## La interfaz

```bash
skm
```

![Pestaña Atención, con todo lo que necesita revisión](docs/atencion.png)

| Tecla | Acción |
|---|---|
| `espacio` / `a` | marcar / marcar todo lo actualizable |
| `u` / `d` | actualizar / eliminar |
| `tab` o `1`-`7` | cambiar de pestaña |
| `/` | buscar |
| `r` / `?` | volver a escanear / ayuda |

Las acciones solo afectan a los elementos marcados que se ven en la vista actual, nunca a los que oculta el filtro. Antes de ejecutar nada verás los comandos exactos:

![Plan de actualización antes de confirmar](docs/plan.png)

La salida completa de cada ejecución se guarda en `~/.local/state/skm/logs/`.

## Línea de comandos

```bash
skm ui                      # forzar la interfaz
skm list                    # inventario en texto (por defecto si no hay terminal)
skm outdated                # solo lo que necesita atención (update / removed / changed)
skm -k skill -a codex       # filtros: --kind, --agent, --status, -q texto
skm -w                      # detalle: id estable, origen, rutas, comando de actualización
skm show rea                # ficha de un componente (nº, id o nombre)
skm --json                  # salida para scripts
skm --offline               # solo inventario, sin red
skm -p ~/www/proyecto       # incluye skills/MCP del proyecto

skm update                  # selector interactivo (espacio = marcar)
skm update find-skills vue  # por nombre, id o nº
skm update --all -n         # plan sin ejecutar
skm update --all            # todo lo confirmado, excepto riesgo alto (--risky para incluirlo)

skm rm                      # selector interactivo para eliminar
skm rm brandkit gpt-taste   # elimina de todos los agentes
skm rm cc-verify -a claude  # solo de Claude (avisa si otro agente comparte la carpeta)
skm rm rea -n               # ver el plan sin ejecutar
```

`rm` usa el comando oficial de cada agente cuando existe (`claude mcp remove`, `codex mcp remove`, `claude plugin uninstall`, `codex plugin remove`, `npm uninstall -g`). Las skills se borran como ficheros, empezando por los enlaces, y se quitan del lock de skills CLI. Antes de borrar se copia todo a `~/.local/state/skm/backups/<ts>-remove/`. No toca lo que se gestiona fuera de `skm`: lo sincronizado desde claude.ai, las skills integradas de Codex, los MCP de OpenCode (que no tiene `mcp remove`) ni los MCP que aporta un plugin. En esos casos indica qué hacer a mano.

Columna `CXO`: qué agentes usan el componente — **C** Claude Code, **X** Codex, **O** OpenCode, `·` no lo usa.

## De dónde sale cada dato

| Componente | Fuente local | Comprobación remota | Actualización |
|---|---|---|---|
| Agentes | `--version` | registro npm | `claude update`, `npm i -g`, `opencode upgrade` |
| Skills (skills CLI) | `~/.agents/.skill-lock.json` | hash del árbol git en GitHub, contra el lock y, si no coincide, contra los archivos en disco | `npx skills update <n> -g -y` (agrupado) |
| Skills en repo git | `.git` de la skill | `git ls-remote` | `git pull --ff-only` |
| Skills de claude.ai / built-in de Codex / de herramientas uv | rutas `synced`, `.system`, `uv tool list` | — | las gestiona su origen |
| Plugins Claude | `installed_plugins.json` + `known_marketplaces.json` | `marketplace.json` remoto o commit | `claude plugin update` |
| Plugins Codex | `config.toml` `[plugins]` + caché | mismo marketplace que Claude | `codex plugin add` |
| Plugins OpenCode | `opencode.json` `plugin` + `plugins/*.js` | npm | — |
| MCP | `~/.claude.json`, `config.toml`, `opencode.json`, `.mcp.json` de plugins | npm / PyPI según `npx`/`uvx`/`uv tool` | `uv tool upgrade`, `npm i -g`; si la versión está fijada, se cambia a mano |

## Estados

`update` versión nueva confirmada · `removed` ya no existe en origen (no se toca nunca) · `changed` el marketplace tiene commits nuevos, pero no hay una versión que comparar, o una skill sin registrar difiere de la del mismo nombre en un repo conocido · `ok` · `floating` `npx`/`uvx` sin versión fijada · `remote` MCP http · `managed` gestionado por otro sistema · `untracked` instalación manual sin origen · `unknown` no se pudo comprobar.

## Seguridad

- Sin `--yes` siempre se pide confirmación. `-n` solo muestra el plan, sin ejecutar nada.
- Antes de actualizar una skill se hace una copia en `~/.local/state/skm/backups/<ts>/`. El registro de la última ejecución queda en `~/.local/state/skm/last-update.json`.
- No edita configuraciones ni lee secretos: de los MCP remotos solo muestra el host.
- El token de GitHub (`GITHUB_TOKEN`, `GH_TOKEN` o `gh auth token`) solo se envía a `api.github.com`.

El prototipo en Python anterior está en `legacy/`.

## Contribuir

Las PR son bienvenidas. Antes de abrir una:

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```

Para avisar de una vulnerabilidad, sigue [SECURITY.md](.github/SECURITY.md).

## Licencia

[MIT](LICENSE)
