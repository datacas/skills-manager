use crate::model::*;
use crate::util::*;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub struct Ctx {
    pub home: PathBuf,
    pub npm_globals: BTreeMap<String, String>,
    pub versions: HashMap<String, Option<String>>,
    pub project: Option<PathBuf>,
    /// ejecutable -> (paquete, versión) de `uv tool list`
    pub uv_tools: HashMap<String, (String, String)>,
}

pub fn parse_uv_tools(out: &str) -> HashMap<String, (String, String)> {
    let mut m = HashMap::new();
    let mut cur: Option<(String, String)> = None;
    for l in out.lines() {
        if let Some(bin) = l.strip_prefix("- ") {
            if let Some(c) = &cur {
                m.insert(bin.trim().to_string(), c.clone());
            }
        } else if let Some((p, v)) = l.split_once(' ') {
            cur = Some((p.to_string(), v.trim().trim_start_matches('v').to_string()));
        }
    }
    m
}

fn s(v: &Value) -> Option<String> {
    v.as_str().map(|x| x.to_string())
}

// ───────────────────────────── agentes ─────────────────────────────

pub fn agents(ctx: &Ctx) -> Vec<Component> {
    let defs = [
        ("claude", "Claude Code", "@anthropic-ai/claude-code", "claude update"),
        ("codex", "Codex", "@openai/codex", "npm i -g @openai/codex@latest"),
        ("opencode", "OpenCode", "opencode-ai", "opencode upgrade"),
    ];
    let mut out = vec![];
    for (bin, label, pkg, upd) in defs {
        let Some(path) = which(bin) else { continue };
        let mut c = Component::new(Kind::Agent, format!("agent:{bin}"), label, "cli");
        c.add_agent(bin);
        c.paths.push(path.to_string_lossy().to_string());
        c.installed = ctx.versions.get(bin).cloned().flatten();
        c.origin = Some(format!("npm:{pkg}"));
        c.check = Check::Npm(pkg.to_string());
        c.update = Some(if ctx.npm_globals.contains_key(pkg) {
            format!("npm i -g {pkg}@latest")
        } else {
            upd.to_string()
        });
        c.risk = Risk::Medium;
        c.revertible = true;
        c.rm(
            bin,
            Removal::Manual(format!("{label} es un agente: desinstálalo con su instalador")),
        );
        out.push(c);
    }
    out
}

// ───────────────────────────── skills ─────────────────────────────

struct Seen {
    name: String,
    seen: PathBuf,
    real: PathBuf,
    agents: &'static [&'static str],
}

fn skill_name(dir: &Path) -> String {
    if let Ok(t) = std::fs::read_to_string(dir.join("SKILL.md")) {
        let mut lines = t.lines();
        if lines.next().map(str::trim) == Some("---") {
            for l in lines.take(40) {
                if l.trim() == "---" {
                    break;
                }
                if let Some(v) = l.strip_prefix("name:") {
                    let v = v.trim().trim_matches(['"', '\'']);
                    if !v.is_empty() {
                        return v.to_string();
                    }
                }
            }
        }
    }
    dir.file_name().unwrap_or_default().to_string_lossy().to_string()
}

fn walk_skills(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.join("SKILL.md").is_file() {
            out.push(p);
        } else if p.is_dir() && depth < 2 {
            walk_skills(&p, depth + 1, out);
        }
    }
}

fn git_info(real: &Path, home: &Path) -> Option<(String, String, String, String)> {
    let has_git = real.join(".git").exists()
        || real
            .parent()
            .is_some_and(|p| p != home && p.join(".git").exists() && !p.ends_with("skills"));
    if !has_git {
        return None;
    }
    let d = real.to_string_lossy().to_string();
    let top = run(&["git", "-C", &d, "rev-parse", "--show-toplevel"])?;
    let url = run(&["git", "-C", &d, "remote", "get-url", "origin"])?;
    let branch = run(&["git", "-C", &d, "symbolic-ref", "--short", "HEAD"])?;
    let local = run(&["git", "-C", &d, "rev-parse", "HEAD"])?;
    Some((top, url, format!("refs/heads/{branch}"), local))
}

/// ~/.claude/skills/<uuid>_<uuid>/<skill>: skills sincronizadas desde claude.ai
fn is_sync_bucket(p: &Path) -> bool {
    p.parent()
        .and_then(|d| d.file_name())
        .map(|n| n.to_string_lossy())
        .is_some_and(|n| {
            n.len() >= 36
                && n.chars().filter(|c| *c == '-').count() >= 4
                && n.chars().all(|c| c.is_ascii_hexdigit() || c == '-' || c == '_')
        })
}

pub fn skills(ctx: &Ctx) -> Vec<Component> {
    let h = &ctx.home;
    let mut roots: Vec<(PathBuf, &'static [&'static str])> = vec![
        (h.join(".claude/skills"), &["claude", "opencode"]),
        (h.join(".agents/skills"), &["codex", "opencode"]),
        (h.join(".codex/skills"), &["codex"]),
        (h.join(".config/opencode/skills"), &["opencode"]),
    ];
    if let Some(p) = &ctx.project {
        roots.push((p.join(".claude/skills"), &["claude", "opencode"]));
        roots.push((p.join(".agents/skills"), &["codex", "opencode"]));
        roots.push((p.join(".codex/skills"), &["codex"]));
        roots.push((p.join(".opencode/skills"), &["opencode"]));
    }
    let mut seen: Vec<Seen> = vec![];
    for (root, agents) in &roots {
        let mut dirs = vec![];
        walk_skills(root, 0, &mut dirs);
        for d in dirs {
            let real = std::fs::canonicalize(&d).unwrap_or(d.clone());
            seen.push(Seen {
                name: skill_name(&d),
                seen: d,
                real,
                agents,
            });
        }
    }

    let lock = read_json(&h.join(".agents/.skill-lock.json"))
        .and_then(|v| v.get("skills").cloned())
        .unwrap_or(Value::Null);
    let project_lock = ctx
        .project
        .as_ref()
        .and_then(|p| read_json(&p.join("skills-lock.json")))
        .and_then(|v| v.get("skills").cloned())
        .unwrap_or(Value::Null);

    let mut groups: BTreeMap<String, Vec<&Seen>> = BTreeMap::new();
    for sn in &seen {
        groups.entry(sn.name.clone()).or_default().push(sn);
    }

    let mut out = vec![];
    for (name, list) in groups {
        let mut c = Component::new(Kind::Skill, format!("skill:{name}"), &name, "manual");
        let mut reals: Vec<&PathBuf> = vec![];
        let mut links = 0;
        for sn in &list {
            sn.agents.iter().for_each(|a| c.add_agent(a));
            c.rm(&sn.agents.join(","), Removal::Delete(sn.seen.to_string_lossy().to_string()));
            if sn.seen != sn.real {
                links += 1;
                c.paths.push(format!(
                    "{} -> {}",
                    tilde(&sn.seen.to_string_lossy()),
                    tilde(&sn.real.to_string_lossy())
                ));
            } else {
                c.paths.push(tilde(&sn.seen.to_string_lossy()));
            }
            if !reals.contains(&&sn.real) {
                reals.push(&sn.real);
            }
        }
        c.backup = reals.iter().map(|r| r.to_string_lossy().to_string()).collect();
        if reals.len() > 1 {
            let mut hashes: Vec<u64> = reals.iter().map(|r| dir_hash(r)).collect();
            hashes.sort();
            hashes.dedup();
            if hashes.len() == 1 {
                c.notes.push(format!("{} copias idénticas", reals.len()));
            } else {
                c.notes
                    .push(format!("{} copias con {} contenidos distintos", reals.len(), hashes.len()));
            }
        }
        if links > 0 {
            c.notes.push(format!("{links} enlace(s) simbólico(s)"));
        }

        let entry = lock.get(&name).or_else(|| project_lock.get(&name));
        let first_real = reals[0];
        if let Some(e) = entry {
            c.source = "skills-cli".into();
            let repo = e.get("source").and_then(s).unwrap_or_default();
            let path = e.get("skillPath").and_then(s).unwrap_or_default();
            let hash = e.get("skillFolderHash").and_then(s).unwrap_or_default();
            let dir = path.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
            c.origin = Some(format!("{repo}/{dir}"));
            c.installed = Some(short(&hash));
            if e.get("sourceType").and_then(|v| v.as_str()) == Some("github") && !hash.is_empty() {
                c.check = Check::SkillTree { repo, dir, hash };
            }
            let scope = if lock.get(&name).is_some() { "-g" } else { "-p" };
            c.update = Some(format!("npx -y skills update {name} {scope} -y"));
            if scope == "-g" {
                c.rm("*", Removal::DropLock(name.clone()));
            }
            c.revertible = true; // skm hace copia de seguridad antes de actualizar
        } else if is_sync_bucket(first_real) {
            c.source = "claude.ai-sync".into();
            c.status = Status::Managed;
            c.notes.push("skill sincronizada desde claude.ai".into());
            c.removals = vec![(
                "*".into(),
                Removal::Manual("se gestiona desde claude.ai (Ajustes → Skills); si la borras aquí vuelve a sincronizarse".to_string()),
            )];
        } else if first_real.to_string_lossy().contains("/.codex/skills/.system") {
            c.source = "codex-builtin".into();
            c.status = Status::Managed;
            c.removals = vec![("*".into(), Removal::Manual("skill integrada de Codex".to_string()))];
        } else if let Some((top, url, refname, local)) = git_info(first_real, h) {
            c.source = "git".into();
            c.origin = Some(url.clone());
            c.installed = Some(short(&local));
            c.update = Some(format!("git -C {top} pull --ff-only"));
            c.revertible = true;
            c.check = Check::GitHead { url, refname, local };
        } else if let Some((pkg, v)) = ctx.uv_tools.get(&name) {
            // p.ej. graphify: la herramienta uv instala su propia skill
            c.source = format!("uv-tool:{pkg}");
            c.origin = Some(format!("pypi:{pkg}"));
            c.installed = Some(v.clone());
            c.status = Status::Managed;
            c.notes.push(format!(
                "la instala la herramienta {pkg}: `uv tool upgrade {pkg}` y reinstalar la skill con {name}"
            ));
            c.removals = vec![(
                "*".into(),
                Removal::Manual(format!("la gestiona {pkg}: usa su propio desinstalador")),
            )];
        } else if let Some(v) = ctx.npm_globals.get(&name) {
            c.source = format!("npm:{name}");
            c.installed = Some(v.clone());
            c.status = Status::Managed;
            c.notes.push(format!("la instala el paquete npm {name}"));
        } else {
            c.status = Status::Untracked;
            c.notes.push("instalación manual: origen desconocido".into());
        }
        out.push(c);
    }
    out
}

// ───────────────────────────── MCP ─────────────────────────────

fn npm_spec(spec: &str) -> (String, Option<String>) {
    let (body, scoped) = match spec.strip_prefix('@') {
        Some(r) => (r, true),
        None => (spec, false),
    };
    match body.split_once('@') {
        Some((p, v)) => (format!("{}{p}", if scoped { "@" } else { "" }), Some(v.to_string())),
        None => (spec.to_string(), None),
    }
}

fn is_pinned(v: &Option<String>) -> bool {
    v.as_deref().is_some_and(|v| v.chars().next().is_some_and(|c| c.is_ascii_digit()))
}

#[allow(clippy::too_many_arguments)]
pub fn mcp(name: &str, agent: &str, scope: &str, command: Option<String>, args: Vec<String>, url: Option<String>, ctx: &Ctx) -> Component {
    let mut c = Component::new(Kind::Mcp, format!("mcp:{name}"), name, scope);
    c.add_agent(agent);
    if let Some(u) = url {
        // sólo esquema+host: nunca rutas/consultas que puedan llevar claves
        let host = u.split('/').take(3).collect::<Vec<_>>().join("/");
        c.origin = Some(host);
        c.status = Status::Remote;
        c.notes.push("remoto: la versión la gestiona el servidor".into());
        return c;
    }
    let Some(cmd) = command else {
        c.notes.push("sin comando ni url".into());
        return c;
    };
    let base = cmd.rsplit('/').next().unwrap_or(&cmd).to_string();
    let positional = || args.iter().find(|a| !a.starts_with('-')).cloned();
    match base.as_str() {
        "npx" | "bunx" | "pnpx" => {
            if let Some(spec) = positional() {
                let (pkg, ver) = npm_spec(&spec);
                c.origin = Some(format!("npm:{pkg}"));
                c.check = Check::Npm(pkg);
                if is_pinned(&ver) {
                    c.installed = ver;
                    c.notes.push("versión fijada en la config: cambiarla a mano".into());
                } else {
                    c.status = Status::Floating;
                    c.installed = Some(ver.unwrap_or_else(|| "latest".into()));
                    c.notes.push(format!("{base} resuelve la versión al arrancar"));
                }
            }
        }
        "uvx" | "uv" => {
            let from = args.iter().position(|a| a == "--from").and_then(|i| args.get(i + 1).cloned());
            let spec = from.or_else(|| args.iter().find(|a| !a.starts_with('-') && *a != "tool" && *a != "run").cloned());
            if let Some(spec) = spec {
                let (pkg, ver) = match spec.split_once("==") {
                    Some((p, v)) => (p.to_string(), Some(v.to_string())),
                    None => (spec.clone(), None),
                };
                if !pkg.starts_with("git+") {
                    c.origin = Some(format!("pypi:{pkg}"));
                    c.check = Check::Pypi(pkg);
                }
                if ver.is_some() {
                    c.installed = ver;
                    c.notes.push("versión fijada en la config: cambiarla a mano".into());
                } else {
                    c.status = Status::Floating;
                    c.installed = Some("latest".into());
                }
            }
        }
        _ => {
            c.origin = Some(format!("bin:{}", tilde(&cmd)));
            if let Some((pkg, v)) = ctx.uv_tools.get(&base) {
                c.origin = Some(format!("uv-tool:{pkg}"));
                c.installed = Some(v.clone());
                c.check = Check::Pypi(pkg.clone());
                c.update = Some(format!("uv tool upgrade {pkg}"));
                c.revertible = true;
            } else if let Some(v) = ctx.npm_globals.get(&base) {
                c.installed = Some(v.clone());
                c.check = Check::Npm(base.clone());
                c.update = Some(format!("npm i -g {base}@latest"));
            } else {
                c.notes.push("binario local: versión no detectable".into());
            }
        }
    }
    c
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(s).collect())
        .unwrap_or_default()
}

fn mcp_from_json(name: &str, v: &Value, agent: &str, scope: &str, ctx: &Ctx) -> Component {
    // Claude: {command,args,url,type}; OpenCode: {type:local, command:[..]} | {type:remote,url}
    let (command, args) = match v.get("command") {
        Some(Value::Array(a)) => {
            let a: Vec<String> = a.iter().filter_map(s).collect();
            (a.first().cloned(), a.get(1..).map(|x| x.to_vec()).unwrap_or_default())
        }
        Some(x) => (s(x), str_list(v.get("args"))),
        None => (None, vec![]),
    };
    mcp(name, agent, scope, command, args, v.get("url").and_then(s), ctx)
}

fn plugin_mcps(dir: &Path, plugin: &str, agent: &str, ctx: &Ctx) -> Vec<Component> {
    let Some(v) = read_json(&dir.join(".mcp.json")) else {
        return vec![];
    };
    let map = v.get("mcpServers").cloned().unwrap_or(v);
    let Some(map) = map.as_object() else { return vec![] };
    map.iter()
        .map(|(n, cfg)| {
            let mut c = mcp_from_json(n, cfg, agent, &format!("plugin:{plugin}"), ctx);
            c.id = format!("mcp:{plugin}/{n}");
            c.update = None;
            if c.status == Status::Unknown {
                c.status = Status::Managed;
            }
            c.notes.push(format!("lo instala el plugin {plugin}; se actualiza con él"));
            c.removals = vec![(
                agent.into(),
                Removal::Manual(format!("lo aporta el plugin {plugin}: elimina el plugin")),
            )];
            c
        })
        .collect()
}

pub fn mcps(ctx: &Ctx) -> Vec<Component> {
    let h = &ctx.home;
    let mut out = vec![];
    if let Some(cj) = read_json(&h.join(".claude.json")) {
        if let Some(m) = cj.get("mcpServers").and_then(|x| x.as_object()) {
            for (n, v) in m {
                let mut c = mcp_from_json(n, v, "claude", "claude:user", ctx);
                c.rm("claude", Removal::Cmd(format!("claude mcp remove {n} -s user")));
                out.push(c);
            }
        }
        if let Some(projects) = cj.get("projects").and_then(|x| x.as_object()) {
            for (path, p) in projects {
                if let Some(m) = p.get("mcpServers").and_then(|x| x.as_object()) {
                    for (n, v) in m {
                        let mut c = mcp_from_json(n, v, "claude", "claude:local", ctx);
                        c.paths.push(tilde(path));
                        c.rm("claude", Removal::Cmd(format!("cd {path} && claude mcp remove {n} -s local")));
                        out.push(c);
                    }
                }
            }
        }
    }
    if let Some(p) = &ctx.project {
        if let Some(m) = read_json(&p.join(".mcp.json")).and_then(|v| v.get("mcpServers").cloned()) {
            for (n, v) in m.as_object().cloned().unwrap_or_default() {
                let mut c = mcp_from_json(&n, &v, "claude", "claude:project", ctx);
                c.rm("claude", Removal::Manual(format!("quitar \"{n}\" de .mcp.json del proyecto")));
                out.push(c);
            }
        }
    }
    if let Ok(t) = std::fs::read_to_string(h.join(".codex/config.toml")) {
        if let Ok(cfg) = t.parse::<toml::Table>() {
            if let Some(m) = cfg.get("mcp_servers").and_then(|x| x.as_table()) {
                for (n, v) in m {
                    let command = v.get("command").and_then(|x| x.as_str()).map(String::from);
                    let args = v
                        .get("args")
                        .and_then(|x| x.as_array())
                        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                        .unwrap_or_default();
                    let url = v.get("url").and_then(|x| x.as_str()).map(String::from);
                    let mut c = mcp(n, "codex", "codex:config", command, args, url, ctx);
                    c.rm("codex", Removal::Cmd(format!("codex mcp remove {n}")));
                    out.push(c);
                }
            }
        }
    }
    let oc = h.join(".config/opencode");
    for f in ["opencode.json", "opencode.jsonc", "config.json"] {
        if let Some(m) = read_json(&oc.join(f)).and_then(|v| v.get("mcp").cloned()) {
            for (n, v) in m.as_object().cloned().unwrap_or_default() {
                let mut c = mcp_from_json(&n, &v, "opencode", "opencode:config", ctx);
                c.rm(
                    "opencode",
                    Removal::Manual(format!("quitar \"{n}\" de ~/.config/opencode/{f} (OpenCode no tiene `mcp remove`)")),
                );
                if v.get("enabled") == Some(&Value::Bool(false)) {
                    c.notes.push("deshabilitado".into());
                }
                out.push(c);
            }
        }
    }
    out
}

/// Fusiona el mismo MCP configurado en varios agentes.
pub fn merge_mcps(list: Vec<Component>) -> Vec<Component> {
    let mut by_key: Vec<Component> = vec![];
    for c in list {
        let key = (c.name.clone(), c.origin.clone(), c.installed.clone());
        if let Some(e) = by_key
            .iter_mut()
            .find(|e| (e.name.clone(), e.origin.clone(), e.installed.clone()) == key)
        {
            for a in c.agents.clone() {
                e.add_agent(&a);
            }
            if !e.source.contains(&c.source) {
                e.source = format!("{}, {}", e.source, c.source);
            }
            e.removals.extend(c.removals);
            for p in c.paths {
                if !e.paths.contains(&p) {
                    e.paths.push(p);
                }
            }
        } else {
            by_key.push(c);
        }
    }
    // IDs únicos cuando hay MCP homónimos con configuración distinta
    let mut counts: HashMap<String, usize> = HashMap::new();
    for c in &by_key {
        *counts.entry(c.id.clone()).or_default() += 1;
    }
    for c in by_key.iter_mut() {
        if counts[&c.id] > 1 {
            c.id = format!("{}@{}", c.id, c.agents.join("+"));
        }
    }
    by_key
}

// ───────────────────────────── plugins ─────────────────────────────

fn mkt_sources(home: &Path) -> HashMap<String, MktSource> {
    let mut m = HashMap::new();
    if let Some(Value::Object(km)) = read_json(&home.join(".claude/plugins/known_marketplaces.json")) {
        for (name, v) in km {
            let src = &v["source"];
            let ms = match src["source"].as_str() {
                Some("github") => src["repo"].as_str().map(|r| MktSource::Github(r.into())),
                Some("git") | Some("url") => src["url"].as_str().map(|u| MktSource::Git(u.into())),
                _ => None,
            };
            m.insert(name, ms.unwrap_or(MktSource::Local));
        }
    }
    m
}

fn mkt_label(m: &MktSource) -> String {
    match m {
        MktSource::Github(r) => format!("github:{r}"),
        MktSource::Git(u) => u.clone(),
        MktSource::Local => "local".into(),
    }
}

pub fn claude_plugins(ctx: &Ctx, mcp_out: &mut Vec<Component>) -> Vec<Component> {
    let h = &ctx.home;
    let mkts = mkt_sources(h);
    let enabled: Map<String, Value> = read_json(&h.join(".claude/settings.json"))
        .and_then(|v| v.get("enabledPlugins").cloned())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut out = vec![];
    let Some(ip) = read_json(&h.join(".claude/plugins/installed_plugins.json")) else {
        return out;
    };
    for (key, arr) in ip["plugins"].as_object().cloned().unwrap_or_default() {
        let Some(arr) = arr.as_array() else { continue };
        let Some(first) = arr.first() else { continue };
        let (pname, mkt) = key.rsplit_once('@').unwrap_or((&key, ""));
        let mut c = Component::new(Kind::Plugin, format!("plugin:claude:{key}"), &key, format!("claude:{mkt}"));
        c.add_agent("claude");
        c.installed = first["version"].as_str().map(String::from);
        let sha = first["gitCommitSha"].as_str().filter(|x| !x.is_empty()).map(String::from);
        if let Some(sha) = &sha {
            c.notes.push(format!("commit {}", short(sha)));
        }
        let src = mkts.get(mkt).cloned().unwrap_or(MktSource::Local);
        c.origin = Some(mkt_label(&src));
        let user = arr.iter().any(|e| e["scope"] == "user");
        let projects: Vec<String> = arr.iter().filter_map(|e| e["projectPath"].as_str()).map(tilde).collect();
        for e in arr {
            if let Some(p) = e["installPath"].as_str() {
                let p = tilde(p);
                if !c.paths.contains(&p) {
                    c.paths.push(p);
                }
            }
        }
        if !projects.is_empty() {
            let mut p = projects.clone();
            p.dedup();
            c.notes.push(format!("scope local en {} proyecto(s): {}", p.len(), p.join(", ")));
        }
        if enabled.get(&key) == Some(&Value::Bool(false)) {
            c.notes.push("deshabilitado".into());
        }
        c.check = Check::Plugin {
            source: src.clone(),
            plugin: pname.to_string(),
            sha,
        };
        if matches!(src, MktSource::Local) {
            c.status = Status::Managed;
            c.notes.push("marketplace local".into());
        }
        c.update = Some(if user {
            format!("claude plugin marketplace update {mkt} && claude plugin update {key} -s user")
        } else {
            let dir = arr.iter().find_map(|e| e["projectPath"].as_str()).unwrap_or(".");
            format!("claude plugin marketplace update {mkt} && cd {dir} && claude plugin update {key} -s local")
        });
        c.risk = Risk::Medium;
        c.revertible = false;
        if user {
            c.rm("claude", Removal::Cmd(format!("claude plugin uninstall {key} -s user")));
        }
        let mut seen_p = vec![];
        for p in arr.iter().filter_map(|e| e["projectPath"].as_str()) {
            if !seen_p.contains(&p) {
                seen_p.push(p);
                c.rm("claude", Removal::Cmd(format!("cd {p} && claude plugin uninstall {key} -s local")));
            }
        }
        if let Some(ipath) = first["installPath"].as_str() {
            let ipath = Path::new(ipath);
            let mut n = vec![];
            walk_skills(&ipath.join("skills"), 0, &mut n);
            if !n.is_empty() {
                c.notes.push(format!("incluye {} skills", n.len()));
            }
            mcp_out.extend(plugin_mcps(ipath, &key, "claude", ctx));
        }
        out.push(c);
    }

    // Plugins sincronizados desde claude.ai
    if let Ok(rd) = std::fs::read_dir(h.join(".claude/plugins/synced")) {
        for bucket in rd.flatten().filter(|e| !e.file_name().to_string_lossy().starts_with('.')) {
            let Ok(items) = std::fs::read_dir(bucket.path()) else { continue };
            for it in items.flatten() {
                let n = it.file_name().to_string_lossy().to_string();
                if n.starts_with('.') || n.ends_with(".json") || !it.path().is_dir() {
                    continue;
                }
                let name = n.split('~').next().unwrap_or(&n).to_string();
                if let Some(prev) = out.iter_mut().find(|x| x.id == format!("plugin:claude.ai:{name}")) {
                    prev.paths.push(tilde(&it.path().to_string_lossy()));
                    continue;
                }
                let mut c = Component::new(Kind::Plugin, format!("plugin:claude.ai:{name}"), &name, "claude.ai-sync");
                c.add_agent("claude");
                c.status = Status::Managed;
                c.paths.push(tilde(&it.path().to_string_lossy()));
                c.notes.push("sincronizado desde claude.ai; se actualiza solo".into());
                c.rm("claude", Removal::Manual("se gestiona desde claude.ai (Ajustes → Plugins)".into()));
                out.push(c);
            }
        }
    }
    out
}

pub fn codex_plugins(ctx: &Ctx, mcp_out: &mut Vec<Component>) -> Vec<Component> {
    let h = &ctx.home;
    let mkts = mkt_sources(h);
    let mut out = vec![];
    let Ok(t) = std::fs::read_to_string(h.join(".codex/config.toml")) else {
        return out;
    };
    let Ok(cfg) = t.parse::<toml::Table>() else { return out };
    let Some(pl) = cfg.get("plugins").and_then(|x| x.as_table()) else {
        return out;
    };
    for (key, v) in pl {
        let (pname, mkt) = key.rsplit_once('@').unwrap_or((key, ""));
        let mut c = Component::new(Kind::Plugin, format!("plugin:codex:{key}"), key, format!("codex:{mkt}"));
        c.add_agent("codex");
        if v.get("enabled").and_then(|x| x.as_bool()) == Some(false) {
            c.notes.push("deshabilitado".into());
        }
        let base = h.join(".codex/plugins/cache").join(mkt).join(pname);
        let mut versions: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&base)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with("plugin-backup"))
                    .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), e.path()))
                    .collect()
            })
            .unwrap_or_default();
        versions.sort();
        if let Some((_, dir)) = versions.last() {
            c.installed = dir.file_name().map(|n| n.to_string_lossy().to_string());
            c.paths.push(tilde(&dir.to_string_lossy()));
            mcp_out.extend(plugin_mcps(dir, key, "codex", ctx));
        }
        if let Some(src) = mkts.get(mkt) {
            // mismo marketplace que Claude: se puede comparar la versión publicada
            c.origin = Some(mkt_label(src));
            c.check = Check::Plugin {
                source: src.clone(),
                plugin: pname.into(),
                sha: None,
            };
        } else {
            c.notes.push("marketplace sin origen comprobable".into());
        }
        c.update = Some(format!("codex plugin marketplace upgrade {mkt} && codex plugin add {key}"));
        c.rm("codex", Removal::Cmd(format!("codex plugin remove {key}")));
        c.risk = Risk::Medium;
        out.push(c);
    }
    out
}

pub fn opencode_plugins(ctx: &Ctx) -> Vec<Component> {
    let oc = ctx.home.join(".config/opencode");
    let mut out = vec![];
    for f in ["opencode.json", "opencode.jsonc", "config.json"] {
        for spec in str_list(read_json(&oc.join(f)).as_ref().and_then(|v| v.get("plugin"))) {
            let (pkg, ver) = npm_spec(&spec);
            let mut c = Component::new(Kind::Plugin, format!("plugin:opencode:{pkg}"), &pkg, "opencode:npm");
            c.add_agent("opencode");
            c.origin = Some(format!("npm:{pkg}"));
            c.check = Check::Npm(pkg.clone());
            if is_pinned(&ver) {
                c.installed = ver;
                c.notes.push("versión fijada en opencode.json".into());
            } else {
                c.status = Status::Floating;
                c.installed = Some(ver.unwrap_or_else(|| "latest".into()));
            }
            c.rm(
                "opencode",
                Removal::Manual(format!("quitar \"{spec}\" de \"plugin\" en ~/.config/opencode/{f}")),
            );
            out.push(c);
        }
    }
    for dir in [oc.join("plugins"), oc.join("plugin")] {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if !(n.ends_with(".js") || n.ends_with(".ts") || n.ends_with(".mjs")) {
                continue;
            }
            let stem = n.rsplit_once('.').map(|x| x.0).unwrap_or(&n).to_string();
            let mut c = Component::new(Kind::Plugin, format!("plugin:opencode:{stem}"), &stem, "opencode:local");
            c.add_agent("opencode");
            c.status = Status::Untracked;
            c.paths.push(tilde(&e.path().to_string_lossy()));
            c.notes.push("plugin local (fichero)".into());
            c.rm("opencode", Removal::Delete(e.path().to_string_lossy().to_string()));
            out.push(c);
        }
    }
    out
}

// ───────────────────────────── npm ─────────────────────────────

pub fn npm(ctx: &Ctx, agent_pkgs: &[&str]) -> Vec<Component> {
    const KEYS: [&str; 10] = [
        "claude",
        "codex",
        "opencode",
        "mcp",
        "skill",
        "agent",
        "omniroute",
        "context7",
        "serena",
        "anthropic",
    ];
    ctx.npm_globals
        .iter()
        .filter(|(n, _)| !agent_pkgs.contains(&n.as_str()) && KEYS.iter().any(|k| n.to_lowercase().contains(k)))
        .map(|(n, v)| {
            let mut c = Component::new(Kind::Npm, format!("npm:{n}"), n, "npm-global");
            c.installed = Some(v.clone());
            c.origin = Some(format!("npm:{n}"));
            c.check = Check::Npm(n.clone());
            c.update = Some(format!("npm i -g {n}@latest"));
            c.revertible = true;
            c.rm("*", Removal::Cmd(format!("npm uninstall -g {n}")));
            c
        })
        .collect()
}
