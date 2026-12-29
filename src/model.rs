use serde::Serialize;

#[derive(Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Agent,
    Plugin,
    Mcp,
    Skill,
    Npm,
}

impl Kind {
    pub fn title(&self) -> &'static str {
        match self {
            Kind::Agent => "AGENTES",
            Kind::Plugin => "PLUGINS",
            Kind::Mcp => "MCP",
            Kind::Skill => "SKILLS",
            Kind::Npm => "PAQUETES NPM",
        }
    }
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// Hay una versión nueva confirmada
    Outdated,
    /// Ya no existe en su origen
    Removed,
    /// Origen con cambios, sin versión comparable
    Changed,
    /// Al día
    Ok,
    /// npx/uvx sin versión fijada: se resuelve al arrancar
    Floating,
    /// Servidor remoto (http/sse)
    Remote,
    /// Gestionado por otro sistema (claude.ai, built-in, marketplace local)
    Managed,
    /// Instalación manual sin origen conocido
    Untracked,
    /// No se pudo comprobar
    Unknown,
    /// Sin comprobar (--offline)
    Unchecked,
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self {
            Status::Outdated => "update",
            Status::Removed => "removed",
            Status::Changed => "changed",
            Status::Ok => "ok",
            Status::Floating => "floating",
            Status::Remote => "remote",
            Status::Managed => "managed",
            Status::Untracked => "untracked",
            Status::Unknown => "unknown",
            Status::Unchecked => "unchecked",
        }
    }
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug)]
pub enum MktSource {
    Github(String),
    Git(String),
    Local,
}

/// Cómo se elimina un componente para uno o varios agentes.
#[derive(Clone, Debug)]
pub enum Removal {
    /// Comando oficial del agente
    Cmd(String),
    /// Borrar estas rutas (enlace o directorio/fichero), con copia previa
    Delete(String),
    /// Quitar la entrada del lock de skills CLI
    DropLock(String),
    /// No se puede hacer automáticamente: instrucción para el usuario
    Manual(String),
}

#[derive(Clone, Debug, Default)]
pub enum Check {
    #[default]
    None,
    /// skills CLI: compara el hash del árbol git de la carpeta en GitHub
    SkillTree {
        repo: String,
        dir: String,
        hash: String,
    },
    /// repositorio git local: compara HEAD local con la rama remota
    GitHead {
        url: String,
        refname: String,
        local: String,
    },
    /// plugin de marketplace (Claude, o Codex con el mismo marketplace)
    Plugin {
        source: MktSource,
        plugin: String,
        sha: Option<String>,
    },
    Npm(String),
    Pypi(String),
}

#[derive(Serialize, Clone, Debug)]
pub struct Component {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub agents: Vec<String>,
    pub source: String,
    pub origin: Option<String>,
    pub paths: Vec<String>,
    pub installed: Option<String>,
    pub latest: Option<String>,
    pub status: Status,
    pub notes: Vec<String>,
    pub update: Option<String>,
    pub risk: Risk,
    pub revertible: bool,
    #[serde(skip)]
    pub check: Check,
    /// Directorios reales a respaldar antes de actualizar
    #[serde(skip)]
    pub backup: Vec<String>,
    /// (agentes afectados separados por coma, acción)
    #[serde(skip)]
    pub removals: Vec<(String, Removal)>,
}

impl Component {
    pub fn new(kind: Kind, id: String, name: impl Into<String>, source: impl Into<String>) -> Self {
        Component {
            id,
            kind,
            name: name.into(),
            agents: vec![],
            source: source.into(),
            origin: None,
            paths: vec![],
            installed: None,
            latest: None,
            status: Status::Unknown,
            notes: vec![],
            update: None,
            risk: Risk::Low,
            revertible: false,
            check: Check::None,
            backup: vec![],
            removals: vec![],
        }
    }

    pub fn add_agent(&mut self, a: &str) {
        if !self.agents.iter().any(|x| x == a) {
            self.agents.push(a.to_string());
        }
    }

    pub fn rm(&mut self, agents: &str, r: Removal) {
        self.removals.push((agents.to_string(), r));
    }

    pub fn removable(&self) -> bool {
        self.removals.iter().any(|(_, r)| !matches!(r, Removal::Manual(_)))
    }

    pub fn updatable(&self) -> bool {
        self.status == Status::Outdated && self.update.is_some()
    }
}

/// Agentes soportados: (id, letra de la columna, nombre). Añadir aquí uno nuevo
/// lo incorpora a la tabla y a la leyenda; su escáner va en scan.rs.
pub const AGENTS: &[(&str, &str, &str)] = &[
    ("claude", "C", "Claude Code"),
    ("codex", "X", "Codex"),
    ("opencode", "O", "OpenCode"),
];
