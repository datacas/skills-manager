use serde_json::Value;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering as AO};
use std::sync::Mutex;

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).expect("HOME no definido")
}

pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(bin)).find(|p| p.is_file())
}

/// Ejecuta un comando sin stdin ni prompts; devuelve stdout si termina bien.
pub fn run<S: AsRef<str>>(argv: &[S]) -> Option<String> {
    let (bin, args) = argv.split_first()?;
    let out = Command::new(bin.as_ref())
        .args(args.iter().map(|a| a.as_ref()))
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn read_json(p: &Path) -> Option<Value> {
    let s = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&s)
        .ok()
        .or_else(|| serde_json::from_str(&strip_jsonc(&s)).ok())
}

/// Quita comentarios y comas finales de JSONC.
pub fn strip_jsonc(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 1;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        } else if c == ',' {
            let mut j = i + 1;
            while j < b.len() && b[j].is_whitespace() {
                j += 1;
            }
            if !matches!(b.get(j), Some('}') | Some(']')) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// Extrae la primera cadena con forma de versión ("v2.2.7", "codex-cli 0.169.0").
pub fn extract_version(s: &str) -> Option<String> {
    s.split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',')
        .map(|t| t.trim_start_matches('v'))
        .find(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains('.'))
        .map(|t| t.to_string())
}

fn nums(v: &str) -> Vec<u64> {
    v.trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| {
            p.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse()
                .unwrap_or(0)
        })
        .collect()
}

pub fn cmp_versions(a: &str, b: &str) -> Ordering {
    let (x, y) = (nums(a), nums(b));
    for i in 0..x.len().max(y.len()) {
        match x.get(i).unwrap_or(&0).cmp(y.get(i).unwrap_or(&0)) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    // a pre-release es menor que la versión final
    match (a.contains('-'), b.contains('-')) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

pub fn major(v: &str) -> u64 {
    nums(v).first().copied().unwrap_or(0)
}

/// Hash de contenido de un directorio (FNV-1a sobre rutas relativas y bytes).
pub fn dir_hash(dir: &Path) -> u64 {
    fn walk(base: &Path, d: &Path, files: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.file_name().is_some_and(|n| n == ".git" || n == "node_modules") {
                continue;
            }
            if p.is_dir() {
                walk(base, &p, files)
            } else {
                files.push(p.strip_prefix(base).unwrap_or(&p).to_path_buf());
            }
        }
    }
    let mut files = vec![];
    walk(dir, dir, &mut files);
    files.sort();
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    for f in files {
        feed(f.to_string_lossy().as_bytes());
        feed(&std::fs::read(dir.join(&f)).unwrap_or_default());
    }
    h
}

/// Hash de árbol git de un directorio, el mismo que publica GitHub para esa carpeta.
/// None si está vacío o algo no se puede leer.
pub fn git_tree_hash(dir: &Path) -> Option<String> {
    fn sha(kind: &str, body: &[u8]) -> sha1_smol::Digest {
        let mut h = sha1_smol::Sha1::new();
        h.update(format!("{kind} {}\0", body.len()).as_bytes());
        h.update(body);
        h.digest()
    }
    fn tree(dir: &Path) -> std::io::Result<Option<sha1_smol::Digest>> {
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = vec![];
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let (name, path) = (e.file_name(), e.path());
            if [".git", "__pycache__", ".DS_Store"].iter().any(|x| name == *x) {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path)?;
            let mut key = name.as_bytes().to_vec();
            let (mode, digest) = if meta.is_symlink() {
                ("120000", sha("blob", std::fs::read_link(&path)?.as_os_str().as_bytes()))
            } else if meta.is_dir() {
                // git no guarda directorios vacíos y ordena los demás como "nombre/"
                let Some(d) = tree(&path)? else { continue };
                key.push(b'/');
                ("40000", d)
            } else {
                let mode = if meta.permissions().mode() & 0o100 != 0 {
                    "100755"
                } else {
                    "100644"
                };
                (mode, sha("blob", &std::fs::read(&path)?))
            };
            let mut entry = format!("{mode} ").into_bytes();
            entry.extend_from_slice(name.as_bytes());
            entry.push(0);
            entry.extend_from_slice(&digest.bytes());
            entries.push((key, entry));
        }
        if entries.is_empty() {
            return Ok(None);
        }
        entries.sort();
        let body: Vec<u8> = entries.into_iter().flat_map(|(_, e)| e).collect();
        Ok(Some(sha("tree", &body)))
    }
    tree(dir).ok().flatten().map(|d| d.to_string())
}

/// map en paralelo con hasta 16 hilos, preservando el orden.
pub fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let n = items.len();
    let idx = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = (0..n).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..n.min(16) {
            s.spawn(|| loop {
                let i = idx.fetch_add(1, AO::SeqCst);
                if i >= n {
                    break;
                }
                let r = f(&items[i]);
                *results[i].lock().unwrap() = Some(r);
            });
        }
    });
    results.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect()
}

pub fn short(s: &str) -> String {
    s.chars().take(7).collect()
}

pub fn tilde(p: &str) -> String {
    let h = home().to_string_lossy().to_string();
    match p.strip_prefix(&h) {
        Some(rest) => format!("~{rest}"),
        None => p.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_tree_hash_coincide_con_git() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let d = std::env::temp_dir().join(format!("skm-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/sub")).unwrap();
        std::fs::create_dir_all(d.join("vacio")).unwrap();
        std::fs::write(d.join("SKILL.md"), "hola\n").unwrap();
        // "a.txt" va antes que "a/" en el orden de git
        std::fs::write(d.join("a.txt"), "x").unwrap();
        std::fs::write(d.join("a/sub/run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(d.join("a/sub/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        symlink("SKILL.md", d.join("enlace")).unwrap();
        let p = d.to_string_lossy().to_string();
        run(&["git", "init", "-q", &p]).unwrap();
        run(&["git", "-C", &p, "-c", "core.autocrlf=false", "add", "-A", "-f"]).unwrap();
        let esperado = run(&["git", "-C", &p, "write-tree"]);
        let obtenido = git_tree_hash(&d);
        std::fs::remove_dir_all(&d).unwrap();
        assert!(esperado.is_some());
        assert_eq!(obtenido, esperado);
    }
}
