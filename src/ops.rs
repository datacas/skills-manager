//! Planes de actualización/eliminación y su ejecución, compartidos por la CLI y la TUI.
use crate::model::*;
use crate::util::*;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub enum Op {
    Shell { label: String, cmd: String, backup: Vec<String> },
    Delete { label: String, path: String },
    DropLock { name: String },
}

impl Op {
    pub fn label(&self) -> String {
        match self {
            Op::Shell { label, .. } | Op::Delete { label, .. } => label.clone(),
            Op::DropLock { name } => name.clone(),
        }
    }
    pub fn describe(&self) -> String {
        match self {
            Op::Shell { cmd, .. } => format!("$ {cmd}"),
            Op::Delete { path, .. } => format!("borrar {}", tilde(path)),
            Op::DropLock { name } => format!("quitar {name} de ~/.agents/.skill-lock.json"),
        }
    }
}

#[derive(Default)]
pub struct Plan {
    pub ops: Vec<Op>,
    /// Avisos: elementos omitidos, pasos manuales, efectos colaterales
    pub notes: Vec<String>,
}

pub fn update_plan(sel: &[&Component], all: &[Component]) -> Plan {
    let mut p = Plan::default();
    for scope in ["-g", "-p"] {
        let skills: Vec<&&Component> = sel
            .iter()
            .filter(|c| c.source == "skills-cli" && c.updatable() && c.update.as_deref().is_some_and(|u| u.contains(&format!(" {scope} "))))
            .collect();
        if !skills.is_empty() {
            let names: Vec<&str> = skills.iter().map(|c| c.name.as_str()).collect();
            p.ops.push(Op::Shell {
                label: format!("{} skill{} (skills CLI)", names.len(), if names.len() == 1 { "" } else { "s" }),
                cmd: format!("npx -y skills update {} {scope} -y", names.join(" ")),
                backup: skills.iter().flat_map(|c| c.backup.clone()).collect(),
            });
        }
    }
    for c in sel.iter().filter(|c| c.source != "skills-cli") {
        match (&c.update, c.updatable()) {
            (Some(cmd), true) => {
                if !p.ops.iter().any(|o| matches!(o, Op::Shell { cmd: x, .. } if x == cmd)) {
                    p.ops.push(Op::Shell {
                        label: format!("{} {}", c.name, ver_arrow(c)),
                        cmd: cmd.clone(),
                        backup: c.backup.clone(),
                    });
                }
            }
            _ => p
                .notes
                .push(format!("{}: sin actualización automática ({})", c.name, c.status.label())),
        }
    }
    for c in all
        .iter()
        .filter(|c| c.status == Status::Removed && sel.iter().any(|s| s.id == c.id))
    {
        p.notes.push(format!("{}: eliminada o movida en origen, no se toca", c.name));
    }
    p
}

pub fn ver_arrow(c: &Component) -> String {
    match (&c.installed, &c.latest) {
        (Some(i), Some(l)) if i != l => format!("{i} → {l}"),
        (Some(i), _) => i.clone(),
        _ => String::new(),
    }
}

fn applies(key: &str, filter: &[String]) -> bool {
    filter.is_empty() || (key != "*" && key.split(',').any(|a| filter.iter().any(|f| f == a)))
}

pub fn remove_plan(sel: &[&Component], agents: &[String]) -> Plan {
    let mut p = Plan::default();
    let (mut cmds, mut dels, mut locks) = (vec![], vec![], vec![]);
    for c in sel {
        let mut any = false;
        for (key, r) in &c.removals {
            if !applies(key, agents) {
                continue;
            }
            any = true;
            match r {
                Removal::Cmd(x) => cmds.push(Op::Shell {
                    label: c.name.clone(),
                    cmd: x.clone(),
                    backup: vec![],
                }),
                Removal::Delete(path) => {
                    let extra: Vec<&str> = key
                        .split(',')
                        .filter(|a| !agents.is_empty() && !agents.iter().any(|f| f == a))
                        .collect();
                    if !extra.is_empty() {
                        p.notes
                            .push(format!("{}: {} también deja de verla ({})", c.name, extra.join(", "), tilde(path)));
                    }
                    dels.push(Op::Delete {
                        label: c.name.clone(),
                        path: path.clone(),
                    })
                }
                Removal::DropLock(n) => locks.push(Op::DropLock { name: n.clone() }),
                Removal::Manual(m) => p.notes.push(format!("{}: {m}", c.name)),
            }
        }
        if !any {
            p.notes.push(format!("{}: no está instalado para {}", c.name, agents.join(",")));
        }
    }
    p.ops.extend(cmds);
    p.ops.extend(dels);
    p.ops.extend(locks);
    p
}

pub fn state_dir() -> PathBuf {
    home().join(".local/state/skm")
}

pub fn stamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn copy_into(src: &Path, root: &Path) -> Result<(), String> {
    let dest = root.join(src.to_string_lossy().trim_start_matches('/'));
    std::fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
    let ok = Command::new("cp")
        .args(["-a", &src.to_string_lossy(), &dest.to_string_lossy()])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(format!("no se pudo copiar {}", src.display()))
    }
}

/// Ejecuta una operación. `out` recibe cada línea de salida (también se escriben en `log`).
pub fn exec(op: &Op, backup_root: &Path, log: &mut impl Write, out: &mut dyn FnMut(&str)) -> Result<(), String> {
    let _ = writeln!(log, "\n### {}\n{}", op.label(), op.describe());
    match op {
        Op::Shell { cmd, backup, .. } => {
            for d in backup {
                copy_into(Path::new(d), backup_root)?;
            }
            let mut child = Command::new("sh")
                .args(["-c", &format!("{cmd} 2>&1")])
                .env("NO_COLOR", "1")
                .env("FORCE_COLOR", "0")
                .env("CI", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let mut tail: Vec<String> = vec![];
            if let Some(so) = child.stdout.take() {
                for line in BufReader::new(so).lines().map_while(Result::ok) {
                    let clean = strip_ansi(&line);
                    let _ = writeln!(log, "{clean}");
                    let t = clean.trim();
                    if !t.is_empty() {
                        out(t);
                        tail.push(t.to_string());
                        if tail.len() > 6 {
                            tail.remove(0);
                        }
                    }
                }
            }
            let st = child.wait().map_err(|e| e.to_string())?;
            if st.success() {
                Ok(())
            } else {
                Err(format!("código {}: {}", st.code().unwrap_or(-1), tail.join(" | ")))
            }
        }
        Op::Delete { path, .. } => {
            let p = Path::new(path);
            let meta = std::fs::symlink_metadata(p).map_err(|_| format!("{} ya no existe", tilde(path)))?;
            copy_into(p, backup_root)?;
            let r = if meta.file_type().is_symlink() || meta.is_file() {
                std::fs::remove_file(p)
            } else {
                std::fs::remove_dir_all(p)
            };
            r.map_err(|e| e.to_string())
        }
        Op::DropLock { name } => {
            let lock = home().join(".agents/.skill-lock.json");
            let mut v = read_json(&lock).ok_or("no se pudo leer el lock")?;
            if v["skills"].as_object_mut().and_then(|m| m.remove(name)).is_none() {
                return Ok(());
            }
            let saved = backup_root.join("skill-lock.json");
            if !saved.exists() {
                std::fs::create_dir_all(backup_root).map_err(|e| e.to_string())?;
                std::fs::copy(&lock, &saved).map_err(|e| e.to_string())?;
            }
            std::fs::write(&lock, serde_json::to_string_pretty(&v).unwrap()).map_err(|e| e.to_string())
        }
    }
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                while let Some(&n) = it.peek() {
                    it.next();
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else if c == '\r' {
            out.clear(); // barras de progreso: quedarse con lo último
        } else {
            out.push(c);
        }
    }
    out
}
