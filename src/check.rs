use crate::model::*;
use crate::util::*;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

#[derive(Hash, PartialEq, Eq, Clone, Debug)]
pub enum Req {
    Http(String),
    Cmd(Vec<String>),
}

/// Listado (no recursivo) del directorio padre: incluye el sha del árbol de cada skill.
fn skill_req(repo: &str, dir: &str) -> Req {
    match dir.rsplit_once('/') {
        Some((parent, _)) => Req::Http(format!("https://api.github.com/repos/{repo}/contents/{parent}")),
        None if dir.is_empty() => Req::Http(format!("https://api.github.com/repos/{repo}/git/trees/HEAD")),
        None => Req::Http(format!("https://api.github.com/repos/{repo}/contents")),
    }
}
pub const NOT_FOUND: &str = "\u{0}404";
fn npm_url(pkg: &str) -> String {
    format!("https://registry.npmjs.org/{pkg}/latest")
}
fn pypi_url(pkg: &str) -> String {
    format!("https://pypi.org/pypi/{pkg}/json")
}
fn mkt_url(repo: &str) -> String {
    format!("https://raw.githubusercontent.com/{repo}/HEAD/.claude-plugin/marketplace.json")
}
fn ls_remote(url: &str, refname: &str) -> Req {
    Req::Cmd(vec!["git".into(), "ls-remote".into(), url.into(), refname.into()])
}

fn reqs_for(c: &Check) -> Vec<Req> {
    match c {
        Check::None => vec![],
        Check::SkillTree { repo, dir, .. } => vec![skill_req(repo, dir)],
        Check::GitHead { url, refname, .. } => vec![ls_remote(url, refname)],
        Check::Plugin { source, .. } => match source {
            MktSource::Github(r) => vec![Req::Http(mkt_url(r)), ls_remote(&format!("https://github.com/{r}.git"), "HEAD")],
            MktSource::Git(u) => vec![ls_remote(u, "HEAD")],
            MktSource::Local => vec![],
        },
        Check::Npm(p) => vec![Req::Http(npm_url(p))],
        Check::Pypi(p) => vec![Req::Http(pypi_url(p))],
    }
}

fn http(agent: &ureq::Agent, url: &str, token: Option<&str>) -> Option<String> {
    let mut r = agent.get(url);
    if url.starts_with("https://api.github.com") {
        r = r.header("Accept", "application/vnd.github+json");
        if let Some(t) = token {
            r = r.header("Authorization", format!("Bearer {t}"));
        }
    }
    match r.call() {
        Ok(mut resp) => resp.body_mut().read_to_string().ok(),
        Err(ureq::Error::StatusCode(404)) => Some(NOT_FOUND.to_string()),
        Err(_) => None,
    }
}

#[allow(dead_code)]
pub fn github_token() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .filter(|t| !t.is_empty())
        .or_else(|| which("gh").and_then(|_| run(&["gh", "auth", "token"])))
}

pub fn run_checks(comps: &mut [Component], token: Option<String>) {
    let mut reqs: Vec<Req> = vec![];
    for c in comps.iter() {
        for r in reqs_for(&c.check) {
            if !reqs.contains(&r) {
                reqs.push(r);
            }
        }
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent(concat!("skm/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let res = par_map(&reqs, |r| match r {
        Req::Http(u) => http(&agent, u, token.as_deref()),
        Req::Cmd(a) => run(a),
    });
    let map: HashMap<Req, Option<String>> = reqs.into_iter().zip(res).collect();
    for c in comps.iter_mut() {
        resolve(c, &map);
    }
    adopt(comps, &map);
}

/// Skills sin registrar: busca su nombre en los directorios de repos ya consultados.
/// Solo el hash confirma el origen; con el nombre no basta para darla por actualizable.
fn adopt(comps: &mut [Component], map: &HashMap<Req, Option<String>>) {
    // nombre -> [(repo, ruta, sha)]
    let mut index: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    for (req, body) in map {
        let (Req::Http(url), Some(body)) = (req, body) else { continue };
        let Some(rest) = url.strip_prefix("https://api.github.com/repos/") else {
            continue;
        };
        let parts: Vec<&str> = rest.splitn(4, '/').collect();
        if parts.len() < 3 || parts[2] != "contents" {
            continue;
        }
        let repo = format!("{}/{}", parts[0], parts[1]);
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(body) else {
            continue;
        };
        for it in items {
            if it["type"] == "dir" {
                if let (Some(n), Some(p), Some(h)) = (it["name"].as_str(), it["path"].as_str(), it["sha"].as_str()) {
                    index
                        .entry(n.to_string())
                        .or_default()
                        .push((repo.clone(), p.to_string(), h.to_string()));
                }
            }
        }
    }
    for c in comps.iter_mut().filter(|c| c.kind == Kind::Skill && c.status == Status::Untracked) {
        if let Some(cands) = index.get_mut(&c.name) {
            cands.sort();
            let locals: Vec<Option<String>> = c.backup.iter().map(|p| git_tree_hash(Path::new(p))).collect();
            let exact = cands
                .iter()
                .find(|(_, _, sha)| !locals.is_empty() && locals.iter().all(|l| l.as_ref() == Some(sha)));
            let (repo, path, sha) = exact.unwrap_or(&cands[0]);
            c.origin = Some(format!("{repo}/{path}"));
            c.latest = Some(short(sha));
            c.installed = locals
                .iter()
                .flatten()
                .find(|l| *l != sha)
                .or(locals.iter().flatten().next())
                .map(|l| short(l));
            c.notes.retain(|n| !n.starts_with("instalación manual"));
            if exact.is_some() {
                c.status = Status::Ok;
                c.notes
                    .push(format!("idéntica a la de {repo}, pero no está registrada en skills CLI"));
            } else {
                c.status = Status::Changed;
                let repos: Vec<&str> = cands.iter().map(|(r, _, _)| r.as_str()).collect();
                c.notes.push(format!(
                    "difiere de la del mismo nombre en {}: versión distinta u otra skill; no se actualiza sola",
                    repos.join(", ")
                ));
            }
            c.notes
                .push(format!("para gestionarla: npx -y skills add {repo} --skill {} -g -y", c.name));
        }
    }
}

fn get<'a>(map: &'a HashMap<Req, Option<String>>, r: &Req) -> Option<&'a String> {
    map.get(r).and_then(|x| x.as_ref())
}

fn first_token(s: &str) -> Option<String> {
    s.split_whitespace().next().map(String::from)
}

fn compare_versions(c: &mut Component, latest: String) {
    let inst = c.installed.clone();
    c.latest = Some(latest.clone());
    if matches!(c.status, Status::Floating | Status::Managed) {
        return;
    }
    let Some(inst) = inst else {
        c.status = Status::Unknown;
        return;
    };
    match cmp_versions(&inst, &latest) {
        Ordering::Less => {
            c.status = Status::Outdated;
            if major(&latest) > major(&inst) {
                c.risk = Risk::High;
                c.notes.push("cambio de versión mayor".into());
            }
        }
        Ordering::Greater => {
            c.status = Status::Ok;
            c.notes.push(format!("instalada por delante de la última publicada ({latest})"));
        }
        Ordering::Equal => c.status = Status::Ok,
    }
}

fn resolve(c: &mut Component, map: &HashMap<Req, Option<String>>) {
    match c.check.clone() {
        Check::None => {}
        Check::SkillTree { repo, dir, hash } => {
            let Some(body) = get(map, &skill_req(&repo, &dir)) else {
                c.status = Status::Unknown;
                c.notes.push("no se pudo consultar GitHub".into());
                return;
            };
            let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let sha = if dir.is_empty() {
                v["sha"].as_str().map(String::from)
            } else {
                v.as_array().and_then(|t| {
                    t.iter()
                        .find(|e| e["path"] == dir.as_str() && e["type"] == "dir")
                        .and_then(|e| e["sha"].as_str().map(String::from))
                })
            };
            match sha {
                Some(sha) => {
                    c.latest = Some(short(&sha));
                    c.status = if sha == hash {
                        Status::Ok
                    } else if !c.backup.is_empty()
                        && c.backup
                            .iter()
                            .all(|p| git_tree_hash(Path::new(p)).as_deref() == Some(sha.as_str()))
                    {
                        // El lock puede estar anticuado si otro instalador copió los archivos
                        c.installed = Some(short(&sha));
                        c.notes.push("al día en disco; el lock de skills CLI está anticuado".into());
                        Status::Ok
                    } else {
                        Status::Outdated
                    };
                }
                None if body != NOT_FOUND && !v.is_array() => {
                    c.status = Status::Unknown;
                    c.notes.push("respuesta inesperada de GitHub (¿límite de peticiones?)".into());
                }
                None => {
                    c.status = Status::Removed;
                    c.risk = Risk::High;
                    c.update = None;
                    c.notes
                        .push(format!("'{dir}' ya no existe en {repo}: eliminada o movida en origen; no se toca"));
                }
            }
        }
        Check::GitHead { url, refname, local } => match get(map, &ls_remote(&url, &refname)).and_then(|s| first_token(s)) {
            Some(remote) => {
                c.latest = Some(short(&remote));
                c.status = if remote == local { Status::Ok } else { Status::Outdated };
            }
            None => {
                c.status = Status::Unknown;
                c.notes.push("no se pudo consultar el remoto git".into());
            }
        },
        Check::Plugin { source, plugin, sha } => {
            let remote_sha = match &source {
                MktSource::Github(r) => get(map, &ls_remote(&format!("https://github.com/{r}.git"), "HEAD")),
                MktSource::Git(u) => get(map, &ls_remote(u, "HEAD")),
                MktSource::Local => None,
            }
            .and_then(|s| first_token(s));
            let version = match &source {
                MktSource::Github(r) => get(map, &Req::Http(mkt_url(r)))
                    .and_then(|b| serde_json::from_str::<Value>(b).ok())
                    .and_then(|v| {
                        let p = v["plugins"].as_array()?.iter().find(|p| p["name"] == plugin.as_str())?.clone();
                        p["version"]
                            .as_str()
                            .or(v["metadata"]["version"]
                                .as_str()
                                .filter(|_| v["plugins"].as_array().map(|a| a.len()) == Some(1)))
                            .map(String::from)
                    }),
                _ => None,
            };
            if let Some(v) = version {
                compare_versions(c, v);
            } else if let (Some(rs), Some(ls)) = (remote_sha, sha) {
                c.latest = Some(short(&rs));
                if rs == ls {
                    c.status = Status::Ok;
                } else {
                    c.status = Status::Changed;
                    c.notes
                        .push("el marketplace tiene commits nuevos; el plugin puede no haber cambiado".into());
                }
            } else if c.status != Status::Managed {
                c.status = Status::Unknown;
            }
        }
        Check::Npm(p) => match get(map, &Req::Http(npm_url(&p))).and_then(|b| serde_json::from_str::<Value>(b).ok()) {
            Some(v) => match v["version"].as_str() {
                Some(l) => compare_versions(c, l.to_string()),
                None => c.status = Status::Unknown,
            },
            None => {
                if c.status != Status::Floating {
                    c.status = Status::Unknown;
                }
                c.notes.push("no se pudo consultar npm".into());
            }
        },
        Check::Pypi(p) => match get(map, &Req::Http(pypi_url(&p))).and_then(|b| serde_json::from_str::<Value>(b).ok()) {
            Some(v) => match v["info"]["version"].as_str() {
                Some(l) => compare_versions(c, l.to_string()),
                None => c.status = Status::Unknown,
            },
            None => {
                if c.status != Status::Floating {
                    c.status = Status::Unknown;
                }
            }
        },
    }
}

/// Modo --offline: marca como sin comprobar todo lo que necesitaba red.
pub fn mark_unchecked(comps: &mut [Component]) {
    for c in comps {
        if !matches!(c.check, Check::None) && matches!(c.status, Status::Unknown) {
            c.status = Status::Unchecked;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adopt_solo_confirma_por_hash() {
        let d = std::env::temp_dir().join(format!("skm-adopt-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), "hola").unwrap();
        let sha = git_tree_hash(&d).unwrap();
        let otro = "0".repeat(40);
        let body = |sha: &str| Some(format!(r#"[{{"type":"dir","name":"x","path":"skills/x","sha":"{sha}"}}]"#));
        let req = |repo: &str| Req::Http(format!("https://api.github.com/repos/{repo}/contents/skills"));
        let probar = |map: HashMap<Req, Option<String>>| {
            let mut c = Component::new(Kind::Skill, "skill:x".into(), "x", "manual");
            c.status = Status::Untracked;
            c.backup = vec![d.to_string_lossy().to_string()];
            let mut v = vec![c];
            adopt(&mut v, &map);
            v.remove(0)
        };
        // con dos repos candidatos gana el que coincide, no el primero
        let igual = probar(HashMap::from([(req("a/a"), body(&otro)), (req("b/b"), body(&sha))]));
        let distinta = probar(HashMap::from([(req("a/a"), body(&otro))]));
        let ajena = probar(HashMap::new());
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!((igual.status, igual.origin.as_deref()), (Status::Ok, Some("b/b/skills/x")));
        assert_eq!(distinta.status, Status::Changed);
        assert!(!distinta.updatable());
        assert_eq!(ajena.status, Status::Untracked);
    }
}
