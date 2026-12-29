mod check;
mod model;
mod ops;
mod scan;
mod tui;
mod ui;
mod util;

use clap::{Args, Parser, Subcommand};
use model::*;
use std::collections::{BTreeMap, HashMap};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use util::*;

#[derive(Parser)]
#[command(
    name = "skm",
    version,
    about = "Inventario y actualizaciones de skills, plugins y MCP de Claude Code, Codex y OpenCode"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    #[command(flatten)]
    f: Filters,
}

#[derive(Args, Clone)]
struct Filters {
    /// Filtrar por tipo (agent, plugin, mcp, skill, npm); repetible
    #[arg(long, short, global = true, value_delimiter = ',')]
    kind: Vec<Kind>,
    /// Filtrar por agente (claude, codex, opencode); repetible
    #[arg(long, short, global = true, value_delimiter = ',')]
    agent: Vec<String>,
    /// Filtrar por estado (outdated, removed, changed, ok, floating, remote, managed, untracked, unknown)
    #[arg(long, short, global = true, value_delimiter = ',')]
    status: Vec<Status>,
    /// Texto a buscar en nombre/ID/origen
    #[arg(long, short = 'q', global = true)]
    query: Option<String>,
    /// No consultar la red (solo inventario)
    #[arg(long, global = true)]
    offline: bool,
    /// Salida JSON
    #[arg(long, global = true)]
    json: bool,
    /// Incluir skills/MCP de un proyecto
    #[arg(long, short, global = true)]
    project: Option<PathBuf>,
    /// Mostrar rutas, ID estable y comando de actualización
    #[arg(long, short, global = true)]
    wide: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Interfaz interactiva (por defecto en una terminal)
    Ui,
    /// Inventario completo en texto
    #[command(alias = "ls")]
    List,
    /// Solo lo que tiene actualización o requiere atención
    Outdated,
    /// Detalle de un componente (ID, nº o nombre)
    Show { target: String },
    /// Eliminar componentes (con --agent, solo de esos agentes)
    #[command(alias = "rm", alias = "uninstall")]
    Remove {
        /// IDs, números o nombres
        targets: Vec<String>,
        /// No pedir confirmación
        #[arg(long, short)]
        yes: bool,
        /// Mostrar el plan sin ejecutar
        #[arg(long, short = 'n')]
        dry_run: bool,
    },
    /// Actualizar componentes (selector interactivo si no se indican)
    #[command(alias = "up")]
    Update {
        /// IDs, números o nombres
        targets: Vec<String>,
        /// Todos los que tengan actualización confirmada
        #[arg(long)]
        all: bool,
        /// Con --all, incluir también los de riesgo alto (versión mayor)
        #[arg(long)]
        risky: bool,
        /// No pedir confirmación
        #[arg(long, short)]
        yes: bool,
        /// Mostrar el plan sin ejecutar
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// No hacer copia de seguridad de las skills
        #[arg(long)]
        no_backup: bool,
    },
}

fn inventory(f: &Filters) -> Vec<Component> {
    let home = home();
    let project = f.project.as_ref().map(|p| std::fs::canonicalize(p).unwrap_or(p.clone()));

    // Comandos lentos en paralelo: versiones de los agentes y npm global
    let probes: Vec<Vec<&str>> = vec![
        vec!["claude", "--version"],
        vec!["codex", "--version"],
        vec!["opencode", "--version"],
        vec!["npm", "ls", "-g", "--depth=0", "--json"],
        vec!["uv", "tool", "list"],
        vec!["gh", "auth", "token"],
    ];
    let env_token = std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .filter(|t| !t.is_empty());
    let out = par_map(&probes, |a| {
        let skip = (a[0] == "gh" && (env_token.is_some() || f.offline)) || which(a[0]).is_none();
        if skip {
            None
        } else {
            run(a)
        }
    });
    let token = env_token.or_else(|| out[5].clone());
    let mut versions = HashMap::new();
    for (i, a) in ["claude", "codex", "opencode"].iter().enumerate() {
        versions.insert(a.to_string(), out[i].as_deref().and_then(extract_version));
    }
    let mut npm_globals = BTreeMap::new();
    if let Some(v) = out[3].as_deref().and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok()) {
        if let Some(deps) = v["dependencies"].as_object() {
            for (n, d) in deps {
                npm_globals.insert(n.clone(), d["version"].as_str().unwrap_or("?").to_string());
            }
        }
    }
    let uv_tools = out[4].as_deref().map(scan::parse_uv_tools).unwrap_or_default();
    let ctx = scan::Ctx {
        home,
        npm_globals,
        versions,
        project,
        uv_tools,
    };

    let mut mcp = scan::mcps(&ctx);
    let mut comps = scan::agents(&ctx);
    comps.extend(scan::claude_plugins(&ctx, &mut mcp));
    comps.extend(scan::codex_plugins(&ctx, &mut mcp));
    comps.extend(scan::opencode_plugins(&ctx));
    comps.extend(scan::merge_mcps(mcp));
    comps.extend(scan::skills(&ctx));
    comps.extend(scan::npm(&ctx, &["@anthropic-ai/claude-code", "@openai/codex", "opencode-ai"]));

    if f.offline {
        check::mark_unchecked(&mut comps);
    } else {
        check::run_checks(&mut comps, token);
    }
    comps.sort_by(|a, b| (a.kind, a.status, &a.name).cmp(&(b.kind, b.status, &b.name)));
    comps
}

fn matches(c: &Component, f: &Filters) -> bool {
    (f.kind.is_empty() || f.kind.contains(&c.kind))
        && (f.agent.is_empty() || f.agent.iter().any(|a| c.agents.contains(a)))
        && (f.status.is_empty() || f.status.contains(&c.status))
        && f.query.as_ref().is_none_or(|q| {
            let q = q.to_lowercase();
            c.name.to_lowercase().contains(&q)
                || c.id.to_lowercase().contains(&q)
                || c.origin.as_deref().unwrap_or("").to_lowercase().contains(&q)
        })
}

fn find<'a>(all: &'a [Component], t: &str) -> Option<&'a Component> {
    if let Ok(n) = t.parse::<usize>() {
        return all.get(n.checked_sub(1)?);
    }
    all.iter()
        .find(|c| c.id == t)
        .or_else(|| all.iter().find(|c| c.name == t))
        .or_else(|| all.iter().find(|c| c.id.ends_with(&format!(":{t}"))))
}

fn scan_with_spinner(f: &Filters) -> Vec<Component> {
    if !std::io::stderr().is_terminal() || f.json {
        return inventory(f);
    }
    let pb = indicatif::ProgressBar::new_spinner()
        .with_style(
            indicatif::ProgressStyle::with_template("{spinner:.cyan} {msg:.dim} {elapsed:.dim}")
                .unwrap()
                .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ "),
        )
        .with_message("escaneando agentes, plugins, MCP y skills…");
    pb.enable_steady_tick(std::time::Duration::from_millis(80));
    let all = inventory(f);
    pb.finish_and_clear();
    all
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let f = cli.f.clone();
    let interactive = std::io::stdout().is_terminal() && std::io::stdin().is_terminal() && !f.json;
    let cmd = cli.cmd.unwrap_or(if interactive { Cmd::Ui } else { Cmd::List });
    if let Cmd::Ui = cmd {
        let fc = f.clone();
        let scanner: std::sync::Arc<dyn Fn() -> Vec<Component> + Send + Sync> = std::sync::Arc::new(move || {
            let all = inventory(&fc);
            all.into_iter().filter(|c| matches(c, &fc)).collect()
        });
        return match tui::run(scanner, f.agent.clone()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error de terminal: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let all = scan_with_spinner(&f);
    match cmd {
        Cmd::Ui => unreachable!(),
        Cmd::List => {
            let view: Vec<(usize, &Component)> = all
                .iter()
                .enumerate()
                .filter(|(_, c)| matches(c, &f))
                .map(|(i, c)| (i + 1, c))
                .collect();
            if f.json {
                ui::json(&view);
            } else {
                ui::table(&view, f.wide);
            }
        }
        Cmd::Outdated => {
            let view: Vec<(usize, &Component)> = all
                .iter()
                .enumerate()
                .filter(|(_, c)| matches!(c.status, Status::Outdated | Status::Removed | Status::Changed) && matches(c, &f))
                .map(|(i, c)| (i + 1, c))
                .collect();
            if f.json {
                ui::json(&view);
            } else {
                ui::table(&view, true);
            }
        }
        Cmd::Show { target } => match find(&all, &target) {
            Some(c) => ui::detail(c),
            None => {
                eprintln!("No encontrado: {target}");
                return ExitCode::FAILURE;
            }
        },
        Cmd::Remove { targets, yes, dry_run } => {
            let cands = all.iter().filter(|c| c.removable() && matches(c, &f)).collect();
            let Some(sel) = ui::select(
                &all,
                cands,
                &targets,
                false,
                "Elementos a ELIMINAR (espacio marca, enter confirma)",
                |_| false,
                find,
            ) else {
                return ExitCode::FAILURE;
            };
            if sel.is_empty() {
                return ExitCode::SUCCESS;
            }
            return ui::run_plan(ops::remove_plan(&sel, &f.agent), "Eliminar", yes, dry_run);
        }
        Cmd::Update {
            targets,
            all: every,
            risky,
            yes,
            dry_run,
            no_backup,
        } => {
            let cands = all
                .iter()
                .filter(|c| c.updatable() && matches(c, &f) && (risky || !every || c.risk != Risk::High))
                .collect();
            let Some(sel) = ui::select(
                &all,
                cands,
                &targets,
                every,
                "Selecciona (espacio marca, a = todos, enter confirma)",
                |c| c.risk != Risk::High,
                find,
            ) else {
                return ExitCode::FAILURE;
            };
            if sel.is_empty() {
                return ExitCode::SUCCESS;
            }
            let mut plan = ops::update_plan(&sel, &all);
            if no_backup {
                for op in plan.ops.iter_mut() {
                    if let ops::Op::Shell { backup, .. } = op {
                        backup.clear();
                    }
                }
            }
            return ui::run_plan(plan, "Actualizar", yes, dry_run);
        }
    }
    if std::io::stdout().is_terminal() && !f.json {
        ui::summary(&all);
    }
    ExitCode::SUCCESS
}
