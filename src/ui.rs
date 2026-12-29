use crate::model::*;
use crate::ops::{self, Op, Plan};
use crate::util::*;
use dialoguer::{theme::ColorfulTheme, Confirm, MultiSelect};
use indicatif::{ProgressBar, ProgressStyle};
use std::io::IsTerminal;
use std::process::ExitCode;
use std::time::{Duration, Instant};

fn color() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}
pub fn paint(s: &str, code: &str) -> String {
    if color() {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}
fn status_color(s: Status) -> &'static str {
    match s {
        Status::Outdated => "1;33",
        Status::Removed => "1;31",
        Status::Changed => "35",
        Status::Ok => "32",
        Status::Unknown => "31",
        _ => "2",
    }
}
pub fn status_icon(s: Status) -> &'static str {
    match s {
        Status::Outdated => "↑",
        Status::Removed => "✗",
        Status::Changed => "~",
        Status::Ok => "✓",
        Status::Floating => "≈",
        Status::Remote => "☁",
        Status::Managed => "◆",
        Status::Untracked => "?",
        Status::Unknown => "!",
        Status::Unchecked => "·",
    }
}
pub fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>())
    }
}
fn pad(s: &str, n: usize) -> String {
    let t = trunc(s, n);
    let len = t.chars().count();
    format!("{t}{}", " ".repeat(n.saturating_sub(len)))
}
pub const AGENT_COLORS: [&str; 3] = ["38;5;209", "38;5;114", "38;5;75"];

fn agents_short(c: &Component) -> String {
    AGENTS
        .iter()
        .enumerate()
        .map(|(i, (a, l, _))| {
            if c.agents.iter().any(|x| x == a) {
                paint(l, AGENT_COLORS[i % 3])
            } else {
                paint("·", "2")
            }
        })
        .collect()
}

pub fn table(view: &[(usize, &Component)], wide: bool) {
    if view.is_empty() {
        println!("Nada que mostrar.");
        return;
    }
    let w = |f: &dyn Fn(&Component) -> String, max: usize| view.iter().map(|(_, c)| f(c).chars().count()).max().unwrap_or(0).min(max);
    let wn = w(&|c| c.name.clone(), 36).max(6);
    let ws = w(&|c| c.source.clone(), 22).max(6);
    let wv = w(&|c| ops::ver_arrow(c), 24).max(7);
    let letters: String = AGENTS.iter().map(|a| a.1).collect();
    let legend: Vec<String> = AGENTS
        .iter()
        .enumerate()
        .map(|(i, (_, l, n))| format!("{} {n}", paint(l, AGENT_COLORS[i % 3])))
        .collect();
    println!("{}  {}", paint("agentes", "2"), legend.join("  "));
    let mut last: Option<Kind> = None;
    for (n, c) in view {
        if last != Some(c.kind) {
            last = Some(c.kind);
            let count = view.iter().filter(|(_, x)| x.kind == c.kind).count();
            println!(
                "\n{} {}",
                paint(&format!("▌{}", c.kind.title()), "1"),
                paint(&count.to_string(), "2")
            );
            println!(
                "{}",
                paint(
                    &format!(
                        "{:>4}  {}  {letters}  {}  {}  ESTADO",
                        "#",
                        pad("NOMBRE", wn),
                        pad("ORIGEN", ws),
                        pad("VERSIÓN", wv)
                    ),
                    "2"
                )
            );
        }
        let ver = ops::ver_arrow(c);
        let ver = if c.status == Status::Outdated {
            paint(&pad(&ver, wv), "33")
        } else {
            pad(if ver.is_empty() { "-" } else { &ver }, wv)
        };
        println!(
            "{:>4}  {}  {}  {}  {}  {}",
            paint(&n.to_string(), "2"),
            pad(&c.name, wn),
            agents_short(c),
            paint(&pad(&c.source, ws), "2"),
            ver,
            paint(&format!("{} {}", status_icon(c.status), c.status.label()), status_color(c.status))
        );
        let important = matches!(c.status, Status::Removed | Status::Changed | Status::Unknown);
        for note in &c.notes {
            if wide || important || note.contains("distintos") {
                println!("      {}", paint(&format!("↳ {note}"), "2"));
            }
        }
        if wide {
            println!("      {}", paint(&format!("id {}", c.id), "2"));
            if let Some(o) = &c.origin {
                println!("      {}", paint(&format!("origen {o}"), "2"));
            }
            for p in &c.paths {
                println!("      {}", paint(&format!("ruta {p}"), "2"));
            }
            if let (true, Some(u)) = (c.status == Status::Outdated, &c.update) {
                println!("      {}", paint(&format!("$ {u}"), "36"));
            }
        }
    }
}

pub fn summary(all: &[Component]) {
    let n = |s: Status| all.iter().filter(|c| c.status == s).count();
    let upd = all.iter().filter(|c| c.updatable()).count();
    let mut parts = vec![format!("{} componentes", all.len())];
    if upd > 0 {
        parts.push(paint(&format!("↑ {upd} actualizables"), "1;33"));
    }
    if n(Status::Removed) > 0 {
        parts.push(paint(&format!("✗ {} eliminados en origen", n(Status::Removed)), "31"));
    }
    parts.push(paint(&format!("? {} sin origen", n(Status::Untracked)), "2"));
    println!("\n{}", parts.join(paint("  ·  ", "2").as_str()));
    if upd > 0 {
        println!(
            "{}",
            paint("  skm update · skm outdated · skm (sin argumentos abre la interfaz)", "2")
        );
    }
}

pub fn json(view: &[(usize, &Component)]) {
    let v: Vec<_> = view.iter().map(|(_, c)| c).collect();
    println!("{}", serde_json::to_string_pretty(&v).unwrap());
}

pub fn detail(c: &Component) {
    println!("{}  {}", paint(&c.name, "1"), paint(&c.id, "2"));
    let row = |k: &str, v: String| println!("  {:<11} {v}", paint(k, "2"));
    row("tipo", format!("{:?}", c.kind).to_lowercase());
    row("agentes", c.agents.join(", "));
    row("fuente", c.source.clone());
    row("origen", c.origin.clone().unwrap_or("-".into()));
    row("instalada", c.installed.clone().unwrap_or("-".into()));
    row("última", c.latest.clone().unwrap_or("-".into()));
    row(
        "estado",
        paint(&format!("{} {}", status_icon(c.status), c.status.label()), status_color(c.status)),
    );
    row("riesgo", format!("{:?}", c.risk).to_lowercase());
    row("reversible", if c.revertible { "sí".into() } else { "no".into() });
    row("actualizar", c.update.clone().unwrap_or("-".into()));
    for p in &c.paths {
        row("ruta", p.clone());
    }
    for n in &c.notes {
        row("nota", n.clone());
    }
}

/// Selección interactiva o por argumentos de los componentes a operar.
pub fn select<'a>(
    all: &'a [Component],
    cands: Vec<&'a Component>,
    targets: &[String],
    every: bool,
    prompt: &str,
    preselect: impl Fn(&Component) -> bool,
    find: for<'b> fn(&'b [Component], &str) -> Option<&'b Component>,
) -> Option<Vec<&'a Component>> {
    if !targets.is_empty() {
        let mut v = vec![];
        for t in targets {
            match find(all, t) {
                Some(c) => v.push(c),
                None => eprintln!("{} {t}: no encontrado", paint("✗", "31")),
            }
        }
        return Some(v);
    }
    if every {
        return Some(cands);
    }
    if cands.is_empty() {
        println!("Nada que hacer.");
        return Some(vec![]);
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("Indica IDs/nombres o --all (no hay terminal interactiva).");
        return None;
    }
    let items: Vec<String> = cands
        .iter()
        .map(|c| {
            format!(
                "{:<7} {:<34} {}{}",
                format!("{:?}", c.kind).to_lowercase(),
                trunc(&c.name, 34),
                ops::ver_arrow(c),
                if c.risk == Risk::High { "  ⚠ riesgo alto" } else { "" }
            )
        })
        .collect();
    let defaults: Vec<bool> = cands.iter().map(|c| preselect(c)).collect();
    match MultiSelect::with_theme(&ColorfulTheme::default())
        .with_prompt(prompt)
        .items(&items)
        .defaults(&defaults)
        .max_length(20)
        .interact_opt()
    {
        Ok(Some(ix)) => Some(ix.into_iter().map(|i| cands[i]).collect()),
        _ => None,
    }
}

/// Muestra el plan, pide confirmación y lo ejecuta con progreso compacto por paso.
pub fn run_plan(plan: Plan, verb: &str, yes: bool, dry_run: bool) -> ExitCode {
    for n in &plan.notes {
        println!("{} {}", paint("!", "33"), paint(n, "2"));
    }
    if plan.ops.is_empty() {
        println!("Nada que ejecutar.");
        return ExitCode::SUCCESS;
    }
    println!("\n{}", paint(&format!("{verb} · {} paso(s)", plan.ops.len()), "1"));
    for (i, op) in plan.ops.iter().enumerate() {
        println!(
            "  {} {}\n    {}",
            paint(&format!("{}.", i + 1), "2"),
            op.label(),
            paint(&op.describe(), "36")
        );
    }
    if dry_run {
        println!("\n{}", paint("simulación: no se ha ejecutado nada", "2"));
        return ExitCode::SUCCESS;
    }
    if !yes {
        if !std::io::stdin().is_terminal() {
            eprintln!("Sin terminal: usa --yes para ejecutar.");
            return ExitCode::FAILURE;
        }
        if !Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt(format!("¿{verb}?"))
            .default(false)
            .interact()
            .unwrap_or(false)
        {
            return ExitCode::SUCCESS;
        }
    }
    println!();
    let ts = ops::stamp();
    let broot = ops::state_dir().join("backups").join(ts.to_string());
    let logs = ops::state_dir().join("logs");
    let _ = std::fs::create_dir_all(&logs);
    let log_path = logs.join(format!("{ts}.log"));
    let mut log: Box<dyn std::io::Write> = match std::fs::File::create(&log_path) {
        Ok(f) => Box::new(f),
        Err(_) => Box::new(std::io::sink()),
    };
    let style = ProgressStyle::with_template("  {spinner:.cyan} {prefix:.bold} {wide_msg:.dim}")
        .unwrap()
        .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ ");
    let total = plan.ops.len();
    let (mut ok_n, mut fail_n) = (0, 0);
    let started = Instant::now();
    for (i, op) in plan.ops.iter().enumerate() {
        let pb = ProgressBar::new_spinner()
            .with_style(style.clone())
            .with_prefix(format!("[{}/{total}] {}", i + 1, op.label()));
        pb.enable_steady_tick(Duration::from_millis(80));
        let t = Instant::now();
        let r = ops::exec(op, &broot, &mut log, &mut |line| pb.set_message(trunc(line, 90)));
        pb.finish_and_clear();
        let secs = format!("{:.1}s", t.elapsed().as_secs_f32());
        match r {
            Ok(()) => {
                ok_n += 1;
                println!("  {} {} {}", paint("✓", "32"), op.label(), paint(&secs, "2"));
            }
            Err(e) => {
                fail_n += 1;
                println!(
                    "  {} {} {}\n    {}",
                    paint("✗", "31"),
                    op.label(),
                    paint(&secs, "2"),
                    paint(&e, "31")
                );
            }
        }
    }
    println!(
        "\n{}  {}",
        if fail_n == 0 {
            paint(&format!("✓ {ok_n}/{total} completados"), "1;32")
        } else {
            paint(&format!("✗ {fail_n} con error · {ok_n} completados"), "1;31")
        },
        paint(&format!("{:.0}s", started.elapsed().as_secs_f32()), "2")
    );
    println!("{}", paint(&format!("  registro  {}", tilde(&log_path.to_string_lossy())), "2"));
    if broot.exists() {
        println!("{}", paint(&format!("  copia     {}", tilde(&broot.to_string_lossy())), "2"));
    }
    if plan.ops.iter().any(|o| matches!(o, Op::Shell { .. })) {
        println!("{}", paint("  reinicia los agentes para cargar los cambios", "2"));
    }
    if fail_n == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
