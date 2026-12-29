//! Interfaz interactiva a pantalla completa (`skm` sin argumentos).
use crate::model::*;
use crate::ops::{self, Op, Plan};
use crate::ui::{status_icon, trunc};
use crate::util::tilde;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::prelude::*;
use ratatui::widgets::*;
use std::collections::HashSet;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TABS: [&str; 7] = ["Atención", "Todo", "Agentes", "Plugins", "MCP", "Skills", "npm"];
const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const AGENT_COLORS: [Color; 3] = [Color::Indexed(209), Color::Indexed(114), Color::Indexed(75)];
const DIM: Color = Color::Indexed(244);
const ACCENT: Color = Color::Indexed(81);

type Scanner = Arc<dyn Fn() -> Vec<Component> + Send + Sync>;

enum Msg {
    Scanned(Vec<Component>, f32),
    Started(usize),
    Line(String),
    Done(usize, Result<(), String>, f32),
    Finished(String, Option<String>),
}

#[derive(Clone)]
enum OpState {
    Pending,
    Running(Instant),
    Ok(f32),
    Err(String, f32),
}

enum Mode {
    Loading(Instant),
    Browse,
    Search,
    Confirm {
        remove: bool,
        plan: Plan,
        scroll: u16,
    },
    Running {
        remove: bool,
        ops: Vec<(Op, OpState)>,
        lines: Vec<String>,
        done: Option<(String, Option<String>)>,
    },
    Help,
}

struct App {
    comps: Vec<Component>,
    tab: usize,
    query: String,
    marked: HashSet<String>,
    table: TableState,
    mode: Mode,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    tick: usize,
    flash: Option<(String, Color, Instant)>,
    scanner: Scanner,
    agent_filter: Vec<String>,
    scan_secs: f32,
}

fn status_color(s: Status) -> Color {
    match s {
        Status::Outdated => Color::Yellow,
        Status::Removed => Color::Red,
        Status::Changed => Color::Magenta,
        Status::Ok => Color::Green,
        Status::Unknown => Color::LightRed,
        _ => DIM,
    }
}

fn in_tab(c: &Component, tab: usize) -> bool {
    match tab {
        0 => matches!(c.status, Status::Outdated | Status::Removed | Status::Changed | Status::Unknown),
        1 => true,
        2 => c.kind == Kind::Agent,
        3 => c.kind == Kind::Plugin,
        4 => c.kind == Kind::Mcp,
        5 => c.kind == Kind::Skill,
        _ => c.kind == Kind::Npm,
    }
}

impl App {
    fn view_of(&self, tab: usize) -> Vec<usize> {
        let q = self.query.to_lowercase();
        self.comps
            .iter()
            .enumerate()
            .filter(|(_, c)| in_tab(c, tab))
            .filter(|(_, c)| {
                q.is_empty()
                    || c.name.to_lowercase().contains(&q)
                    || c.source.to_lowercase().contains(&q)
                    || c.id.to_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }
    fn view(&self) -> Vec<usize> {
        self.view_of(self.tab)
    }
    fn current(&self) -> Option<&Component> {
        let v = self.view();
        self.table.selected().and_then(|i| v.get(i)).map(|&i| &self.comps[i])
    }
    fn clamp(&mut self) {
        let n = self.view().len();
        match self.table.selected() {
            _ if n == 0 => self.table.select(None),
            Some(i) if i >= n => self.table.select(Some(n - 1)),
            None => self.table.select(Some(0)),
            _ => {}
        }
    }
    fn mv(&mut self, d: i64) {
        let n = self.view().len() as i64;
        if n == 0 {
            return;
        }
        let i = self.table.selected().unwrap_or(0) as i64;
        self.table.select(Some((i + d).clamp(0, n - 1) as usize));
    }
    fn set_tab(&mut self, t: usize) {
        self.tab = t % TABS.len();
        self.table.select(Some(0));
        self.clamp();
    }
    fn flash(&mut self, s: impl Into<String>, c: Color) {
        self.flash = Some((s.into(), c, Instant::now()));
    }
    /// Marcados visibles en la vista actual; si no hay, el elemento bajo el cursor.
    /// Nunca actúa sobre marcas ocultas por la pestaña o el filtro.
    fn selection(&self) -> Vec<&Component> {
        let marked: Vec<&Component> = self
            .view()
            .into_iter()
            .map(|i| &self.comps[i])
            .filter(|c| self.marked.contains(&c.id))
            .collect();
        if marked.is_empty() {
            self.current().into_iter().collect()
        } else {
            marked
        }
    }
    fn selection_count(&self) -> usize {
        self.view().into_iter().filter(|&i| self.marked.contains(&self.comps[i].id)).count()
    }
    fn rescan(&mut self) {
        self.mode = Mode::Loading(Instant::now());
        let (tx, scan) = (self.tx.clone(), self.scanner.clone());
        std::thread::spawn(move || {
            let t = Instant::now();
            let c = scan();
            let _ = tx.send(Msg::Scanned(c, t.elapsed().as_secs_f32()));
        });
    }
    fn run(&mut self, remove: bool, plan: Plan) {
        let ops_list: Vec<Op> = plan.ops.clone();
        self.mode = Mode::Running {
            remove,
            ops: plan.ops.into_iter().map(|o| (o, OpState::Pending)).collect(),
            lines: vec![],
            done: None,
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let ts = ops::stamp();
            let broot = ops::state_dir()
                .join("backups")
                .join(format!("{ts}{}", if remove { "-remove" } else { "" }));
            let logs = ops::state_dir().join("logs");
            let _ = std::fs::create_dir_all(&logs);
            let log_path = logs.join(format!("{ts}.log"));
            let mut log: Box<dyn std::io::Write> = match std::fs::File::create(&log_path) {
                Ok(f) => Box::new(f),
                Err(_) => Box::new(std::io::sink()),
            };
            for (i, op) in ops_list.iter().enumerate() {
                let _ = tx.send(Msg::Started(i));
                let t = Instant::now();
                let r = ops::exec(op, &broot, &mut log, &mut |l| {
                    let _ = tx.send(Msg::Line(l.to_string()));
                });
                let _ = tx.send(Msg::Done(i, r, t.elapsed().as_secs_f32()));
            }
            let b = broot.exists().then(|| tilde(&broot.to_string_lossy()));
            let _ = tx.send(Msg::Finished(tilde(&log_path.to_string_lossy()), b));
        });
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Scanned(c, secs) => {
                self.comps = c;
                self.scan_secs = secs;
                self.marked.retain(|id| self.comps.iter().any(|c| &c.id == id));
                self.mode = Mode::Browse;
                if self.view_of(0).is_empty() && self.tab == 0 {
                    self.tab = 1;
                }
                self.clamp();
            }
            m => {
                if let Mode::Running { ops, lines, done, .. } = &mut self.mode {
                    match m {
                        Msg::Started(i) => ops[i].1 = OpState::Running(Instant::now()),
                        Msg::Line(l) => {
                            lines.push(l);
                            if lines.len() > 400 {
                                lines.drain(..100);
                            }
                        }
                        Msg::Done(i, r, s) => {
                            ops[i].1 = match r {
                                Ok(()) => OpState::Ok(s),
                                Err(e) => OpState::Err(e, s),
                            }
                        }
                        Msg::Finished(log, b) => *done = Some((log, b)),
                        Msg::Scanned(..) => {}
                    }
                }
            }
        }
    }

    /// Devuelve true para salir.
    fn on_key(&mut self, k: KeyEvent) -> bool {
        let ctrl_c = k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c');
        match &mut self.mode {
            Mode::Loading(_) => return ctrl_c || k.code == KeyCode::Char('q'),
            Mode::Help => self.mode = Mode::Browse,
            Mode::Search => match k.code {
                KeyCode::Esc => {
                    self.query.clear();
                    self.mode = Mode::Browse;
                    self.clamp();
                }
                KeyCode::Enter | KeyCode::Down | KeyCode::Up => self.mode = Mode::Browse,
                KeyCode::Backspace => {
                    self.query.pop();
                    self.clamp();
                }
                KeyCode::Char(c) if !ctrl_c => {
                    self.query.push(c);
                    self.table.select(Some(0));
                    self.clamp();
                }
                _ => return ctrl_c,
            },
            Mode::Confirm { remove, plan, scroll } => match k.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                    let (r, p) = (*remove, std::mem::take(plan));
                    if p.ops.is_empty() {
                        self.mode = Mode::Browse;
                    } else {
                        self.run(r, p);
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                _ => self.mode = Mode::Browse,
            },
            Mode::Running { done, ops, .. } => {
                if done.is_some() && matches!(k.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q')) {
                    let failed = ops.iter().filter(|(_, s)| matches!(s, OpState::Err(..))).count();
                    self.marked.clear();
                    self.rescan();
                    if failed > 0 {
                        self.flash(format!("{failed} paso(s) con error: revisa el registro"), Color::Red);
                    } else {
                        self.flash("Listo. Reinicia los agentes para cargar los cambios.", Color::Green);
                    }
                } else if ctrl_c {
                    self.flash("Espera a que termine la ejecución", Color::Yellow);
                }
            }
            Mode::Browse => match k.code {
                _ if ctrl_c => return true,
                KeyCode::Char('q') => return true,
                KeyCode::Esc if !self.query.is_empty() => {
                    self.query.clear();
                    self.clamp();
                }
                KeyCode::Esc if !self.marked.is_empty() => self.marked.clear(),
                KeyCode::Esc => return true,
                KeyCode::Down | KeyCode::Char('j') => self.mv(1),
                KeyCode::Up | KeyCode::Char('k') => self.mv(-1),
                KeyCode::PageDown => self.mv(15),
                KeyCode::PageUp => self.mv(-15),
                KeyCode::Home | KeyCode::Char('g') => self.mv(-100_000),
                KeyCode::End | KeyCode::Char('G') => self.mv(100_000),
                KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => self.set_tab(self.tab + 1),
                KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => self.set_tab(self.tab + TABS.len() - 1),
                KeyCode::Char(c @ '1'..='7') => self.set_tab(c as usize - '1' as usize),
                KeyCode::Char(' ') => {
                    if let Some(id) = self.current().map(|c| c.id.clone()) {
                        if !self.marked.remove(&id) {
                            self.marked.insert(id);
                        }
                        self.mv(1);
                    }
                }
                KeyCode::Char('a') => {
                    let ids: Vec<String> = self
                        .view()
                        .into_iter()
                        .map(|i| &self.comps[i])
                        .filter(|c| c.updatable())
                        .map(|c| c.id.clone())
                        .collect();
                    if ids.is_empty() {
                        self.flash("No hay actualizables en esta vista", Color::Yellow);
                    } else if ids.iter().all(|i| self.marked.contains(i)) {
                        ids.iter().for_each(|i| {
                            self.marked.remove(i);
                        });
                    } else {
                        self.marked.extend(ids);
                    }
                }
                KeyCode::Char('u') => {
                    let sel = self.selection();
                    let plan = ops::update_plan(&sel, &self.comps);
                    if plan.ops.is_empty() {
                        let why = plan.notes.first().cloned().unwrap_or("Nada que actualizar".into());
                        self.flash(why, Color::Yellow);
                    } else {
                        self.mode = Mode::Confirm {
                            remove: false,
                            plan,
                            scroll: 0,
                        };
                    }
                }
                KeyCode::Char('d') | KeyCode::Delete => {
                    let sel = self.selection();
                    let plan = ops::remove_plan(&sel, &self.agent_filter);
                    if plan.ops.is_empty() {
                        let why = plan.notes.first().cloned().unwrap_or("No se puede eliminar".into());
                        self.flash(why, Color::Yellow);
                    } else {
                        self.mode = Mode::Confirm {
                            remove: true,
                            plan,
                            scroll: 0,
                        };
                    }
                }
                KeyCode::Char('/') => self.mode = Mode::Search,
                KeyCode::Char('r') => self.rescan(),
                KeyCode::Char('?') => self.mode = Mode::Help,
                _ => {}
            },
        }
        false
    }
}

// ───────────────────────────── dibujo ─────────────────────────────

fn agent_cells(c: &Component) -> Line<'static> {
    Line::from(
        AGENTS
            .iter()
            .enumerate()
            .map(|(i, (a, l, _))| {
                if c.agents.iter().any(|x| x == a) {
                    Span::styled(l.to_string(), Style::new().fg(AGENT_COLORS[i % 3]).bold())
                } else {
                    Span::styled("·", Style::new().fg(Color::Indexed(238)))
                }
            })
            .collect::<Vec<_>>(),
    )
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(4));
    let h = h.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

fn draw(f: &mut Frame, app: &mut App) {
    let [head, tabs, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(f.area());
    draw_header(f, app, head);
    draw_tabs(f, app, tabs);
    if f.area().width >= 118 {
        let [t, d] = Layout::horizontal([Constraint::Min(60), Constraint::Length(48)]).areas(body);
        draw_table(f, app, t);
        draw_detail(f, app, d);
    } else {
        let [t, d] = Layout::vertical([Constraint::Min(6), Constraint::Length(11)]).areas(body);
        draw_table(f, app, t);
        draw_detail(f, app, d);
    }
    draw_footer(f, app, foot);
    match &app.mode {
        Mode::Loading(t) => draw_loading(f, *t, app.tick),
        Mode::Confirm { remove, plan, scroll } => draw_confirm(f, *remove, plan, *scroll),
        Mode::Running { remove, ops, lines, done } => draw_running(f, *remove, ops, lines, done, app.tick),
        Mode::Help => draw_help(f),
        _ => {}
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let mut spans = vec![
        Span::styled(" skm ", Style::new().bg(ACCENT).fg(Color::Black).bold()),
        Span::raw("  "),
    ];
    for (i, (a, l, n)) in AGENTS.iter().enumerate() {
        let Some(c) = app.comps.iter().find(|c| c.kind == Kind::Agent && c.agents.iter().any(|x| x == a)) else {
            continue;
        };
        spans.push(Span::styled(format!("{l} "), Style::new().fg(AGENT_COLORS[i % 3]).bold()));
        spans.push(Span::raw(format!("{n} ")));
        spans.push(Span::styled(c.installed.clone().unwrap_or("?".into()), Style::new().fg(DIM)));
        if c.status == Status::Outdated {
            spans.push(Span::styled(
                format!(" → {}", c.latest.clone().unwrap_or_default()),
                Style::new().fg(Color::Yellow),
            ));
        }
        spans.push(Span::raw("   "));
    }
    let n = |s: Status| app.comps.iter().filter(|c| c.status == s).count();
    let right = Line::from(vec![
        Span::styled(
            format!("↑ {} ", app.comps.iter().filter(|c| c.updatable()).count()),
            Style::new().fg(Color::Yellow).bold(),
        ),
        Span::styled(format!(" ✗ {} ", n(Status::Removed)), Style::new().fg(Color::Red)),
        Span::styled(format!(" ? {} ", n(Status::Untracked)), Style::new().fg(DIM)),
        Span::styled(
            format!(" {} componentes · {:.1}s ", app.comps.len(), app.scan_secs),
            Style::new().fg(DIM),
        ),
    ])
    .right_aligned();
    f.render_widget(Line::from(spans), area);
    f.render_widget(right, area);
}

fn draw_tabs(f: &mut Frame, app: &App, area: Rect) {
    let titles: Vec<Line> = TABS
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let n = app.view_of(i).len();
            let style = if i == 0 && n > 0 {
                Style::new().fg(Color::Yellow)
            } else {
                Style::new()
            };
            Line::from(vec![
                Span::styled(format!("{} ", i + 1), Style::new().fg(DIM)),
                Span::styled(t.to_string(), style),
                Span::styled(format!(" {n}"), Style::new().fg(DIM)),
            ])
        })
        .collect();
    let tabs = Tabs::new(titles)
        .select(app.tab)
        .highlight_style(Style::new().fg(ACCENT).bold().underlined())
        .divider(Span::styled("│", Style::new().fg(Color::Indexed(238))))
        .padding(" ", " ")
        .block(
            Block::new()
                .borders(Borders::BOTTOM)
                .border_style(Style::new().fg(Color::Indexed(238))),
        );
    f.render_widget(tabs, area);
}

fn draw_table(f: &mut Frame, app: &mut App, area: Rect) {
    let view = app.view();
    let letters: String = AGENTS.iter().map(|a| a.1).collect();
    let header = Row::new(vec![
        Cell::from(""),
        "NOMBRE".into(),
        letters.into(),
        "ORIGEN".into(),
        "VERSIÓN".into(),
        "ESTADO".into(),
    ])
    .style(Style::new().fg(DIM).bold())
    .bottom_margin(0);
    let mut last_kind = None;
    let rows: Vec<Row> = view
        .iter()
        .map(|&i| {
            let c = &app.comps[i];
            let mark = if app.marked.contains(&c.id) {
                Span::styled("●", Style::new().fg(ACCENT).bold())
            } else {
                Span::raw(" ")
            };
            let ver = ops::ver_arrow(c);
            let ver_style = if c.status == Status::Outdated {
                Style::new().fg(Color::Yellow)
            } else {
                Style::new().fg(DIM)
            };
            let kind_tag = if app.tab == 0 || app.tab == 1 {
                let show = last_kind != Some(c.kind);
                last_kind = Some(c.kind);
                if show {
                    format!("{:<6} ", format!("{:?}", c.kind).to_lowercase())
                } else {
                    "       ".into()
                }
            } else {
                String::new()
            };
            let name = Line::from(vec![
                Span::styled(kind_tag, Style::new().fg(Color::Indexed(240))),
                Span::raw(c.name.clone()),
            ]);
            Row::new(vec![
                Cell::from(mark),
                Cell::from(name),
                Cell::from(agent_cells(c)),
                Cell::from(Span::styled(c.source.clone(), Style::new().fg(DIM))),
                Cell::from(Span::styled(if ver.is_empty() { "—".into() } else { ver }, ver_style)),
                Cell::from(Span::styled(
                    format!("{} {}", status_icon(c.status), c.status.label()),
                    Style::new().fg(status_color(c.status)),
                )),
            ])
        })
        .collect();
    let title = if app.query.is_empty() {
        format!(" {} ", TABS[app.tab])
    } else {
        format!(" {} · filtro «{}» ", TABS[app.tab], app.query)
    };
    let empty = rows.is_empty();
    let table = Table::new(
        rows,
        [
            Constraint::Length(1),
            Constraint::Fill(3),
            Constraint::Length(AGENTS.len() as u16),
            Constraint::Fill(2),
            Constraint::Length(22),
            Constraint::Length(11),
        ],
    )
    .header(header)
    .column_spacing(2)
    .row_highlight_style(Style::new().bg(Color::Indexed(236)).bold())
    .highlight_symbol("▌")
    .block(
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(Color::Indexed(238)))
            .title(Span::styled(title, Style::new().fg(ACCENT))),
    );
    f.render_stateful_widget(table, area, &mut app.table);
    if empty && !matches!(app.mode, Mode::Loading(_)) {
        let msg = if app.tab == 0 {
            "✓ Todo al día: nada requiere atención"
        } else {
            "Sin resultados"
        };
        f.render_widget(Paragraph::new(msg).fg(DIM).centered(), centered(area, 44, 1));
    }
}

fn draw_detail(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(Color::Indexed(238)))
        .title(Span::styled(" detalle ", Style::new().fg(DIM)));
    let Some(c) = app.current() else {
        f.render_widget(block, area);
        return;
    };
    let k = |s: &str| Span::styled(format!("{s:<10}"), Style::new().fg(DIM));
    let mut lines = vec![
        Line::from(Span::styled(c.name.clone(), Style::new().bold())),
        Line::from(Span::styled(c.id.clone(), Style::new().fg(DIM))),
        Line::raw(""),
        Line::from(vec![
            k("estado"),
            Span::styled(
                format!("{} {}", status_icon(c.status), c.status.label()),
                Style::new().fg(status_color(c.status)).bold(),
            ),
        ]),
        Line::from(vec![k("agentes"), Span::raw(c.agents.join(", "))]),
        Line::from(vec![k("fuente"), Span::raw(c.source.clone())]),
    ];
    if let Some(o) = &c.origin {
        lines.push(Line::from(vec![k("origen"), Span::raw(o.clone())]));
    }
    lines.push(Line::from(vec![
        k("instalada"),
        Span::raw(c.installed.clone().unwrap_or("—".into())),
    ]));
    lines.push(Line::from(vec![
        k("última"),
        Span::styled(
            c.latest.clone().unwrap_or("—".into()),
            if c.status == Status::Outdated {
                Style::new().fg(Color::Yellow)
            } else {
                Style::new()
            },
        ),
    ]));
    if c.updatable() {
        let risk = match c.risk {
            Risk::High => Span::styled("alto (versión mayor)", Style::new().fg(Color::Red)),
            Risk::Medium => Span::styled("medio", Style::new().fg(Color::Yellow)),
            Risk::Low => Span::styled("bajo", Style::new().fg(Color::Green)),
        };
        lines.push(Line::from(vec![k("riesgo"), risk]));
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            format!("$ {}", c.update.clone().unwrap_or_default()),
            Style::new().fg(Color::Cyan),
        )));
    }
    if !c.notes.is_empty() {
        lines.push(Line::raw(""));
        for n in &c.notes {
            lines.push(Line::from(vec![
                Span::styled("• ", Style::new().fg(Color::Yellow)),
                Span::raw(n.clone()),
            ]));
        }
    }
    if !c.paths.is_empty() {
        lines.push(Line::raw(""));
        for p in c.paths.iter().take(6) {
            lines.push(Line::from(Span::styled(p.clone(), Style::new().fg(DIM))));
        }
        if c.paths.len() > 6 {
            lines.push(Line::from(Span::styled(
                format!("… y {} más", c.paths.len() - 6),
                Style::new().fg(DIM),
            )));
        }
    }
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(block), area);
}

fn key(k: &str, d: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!(" {k} "), Style::new().fg(Color::Black).bg(Color::Indexed(245))),
        Span::styled(format!(" {d}  "), Style::new().fg(DIM)),
    ]
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    if let Some((msg, color, t)) = &app.flash {
        if t.elapsed() < Duration::from_secs(5) {
            f.render_widget(Line::from(Span::styled(format!(" {msg}"), Style::new().fg(*color).bold())), area);
            return;
        }
    }
    let spans: Vec<Span> = match app.mode {
        Mode::Search => vec![
            Span::styled(" / ", Style::new().fg(Color::Black).bg(ACCENT)),
            Span::raw(format!(" {}", app.query)),
            Span::styled("█", Style::new().fg(ACCENT)),
            Span::styled("   enter aplicar · esc borrar", Style::new().fg(DIM)),
        ],
        _ => {
            let mut v = vec![];
            if !app.marked.is_empty() {
                let visible = app.selection_count();
                let hidden = app.marked.len() - visible;
                let txt = if visible == 0 {
                    format!(" {hidden} marcados, ocultos por el filtro ")
                } else if hidden > 0 {
                    format!(" {visible} marcados (+{hidden} ocultos) ")
                } else {
                    format!(" {visible} marcados ")
                };
                v.push(Span::styled(txt, Style::new().fg(Color::Black).bg(ACCENT).bold()));
                v.push(Span::raw(" "));
            }
            let keys: &[(&str, &str)] = if area.width >= 130 {
                &[
                    ("espacio", "marcar"),
                    ("a", "marcar actualizables"),
                    ("u", "actualizar"),
                    ("d", "eliminar"),
                    ("/", "buscar"),
                    ("tab", "vista"),
                    ("r", "refrescar"),
                    ("?", "ayuda"),
                    ("q", "salir"),
                ]
            } else {
                &[
                    ("␣", "marcar"),
                    ("u", "actualizar"),
                    ("d", "eliminar"),
                    ("/", "buscar"),
                    ("?", "ayuda"),
                    ("q", "salir"),
                ]
            };
            for (k, d) in keys {
                v.extend(key(k, d));
            }
            v
        }
    };
    f.render_widget(Line::from(spans), area);
}

fn draw_loading(f: &mut Frame, t: Instant, tick: usize) {
    let area = centered(f.area(), 54, 5);
    f.render_widget(Clear, area);
    let p = Paragraph::new(vec![
        Line::raw(""),
        Line::from(vec![
            Span::styled(SPIN[tick % SPIN.len()], Style::new().fg(ACCENT)),
            Span::raw(" Escaneando agentes, plugins, MCP y skills…"),
        ]),
        Line::from(Span::styled(
            format!("{:.1}s · consultando npm, PyPI y GitHub en paralelo", t.elapsed().as_secs_f32()),
            Style::new().fg(DIM),
        )),
    ])
    .centered()
    .block(
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(ACCENT)),
    );
    f.render_widget(p, area);
}

fn draw_confirm(f: &mut Frame, remove: bool, plan: &Plan, scroll: u16) {
    let color = if remove { Color::Red } else { Color::Yellow };
    // Agrupa por componente: una cabecera y como mucho 3 acciones
    let mut groups: Vec<(String, Vec<&Op>)> = vec![];
    for op in &plan.ops {
        let l = op.label();
        match groups.iter_mut().find(|(g, _)| *g == l) {
            Some((_, v)) => v.push(op),
            None => groups.push((l, vec![op])),
        }
    }
    let mut lines = vec![];
    if remove {
        lines.push(Line::from(Span::styled(
            format!("Se eliminarán {} componente(s). Antes se hará copia de seguridad.", groups.len()),
            Style::new().fg(Color::Red).bold(),
        )));
        lines.push(Line::raw(""));
    }
    for (label, ops) in &groups {
        lines.push(Line::from(vec![
            Span::styled("• ", Style::new().fg(color)),
            Span::styled(label.clone(), Style::new().bold()),
        ]));
        for op in ops.iter().take(3) {
            let st = if matches!(op, Op::Shell { .. }) { Color::Cyan } else { DIM };
            lines.push(Line::from(Span::styled(format!("    {}", op.describe()), Style::new().fg(st))));
        }
        if ops.len() > 3 {
            lines.push(Line::from(Span::styled(
                format!("    … y {} más", ops.len() - 3),
                Style::new().fg(DIM),
            )));
        }
    }
    if !plan.notes.is_empty() {
        lines.push(Line::raw(""));
        for n in &plan.notes {
            lines.push(Line::from(vec![
                Span::styled("! ", Style::new().fg(Color::Yellow).bold()),
                Span::styled(n.clone(), Style::new().fg(DIM)),
            ]));
        }
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(" enter ", Style::new().fg(Color::Black).bg(color).bold()),
        Span::raw(if remove { " eliminar   " } else { " ejecutar   " }),
        Span::styled(" esc ", Style::new().fg(Color::Black).bg(Color::Indexed(245))),
        Span::raw(" cancelar   "),
        Span::styled("↑↓ desplazar", Style::new().fg(DIM)),
    ]));
    let h = lines.len() as u16 + 3;
    let area = centered(f.area(), 100, h.max(8));
    f.render_widget(Clear, area);
    let title = if remove { " Eliminar " } else { " Actualizar " };
    f.render_widget(
        Paragraph::new(lines).scroll((scroll, 0)).wrap(Wrap { trim: false }).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(color))
                .title(Span::styled(title, Style::new().fg(color).bold()))
                .padding(Padding::horizontal(1)),
        ),
        area,
    );
}

fn draw_running(
    f: &mut Frame,
    remove: bool,
    ops: &[(Op, OpState)],
    lines: &[String],
    done: &Option<(String, Option<String>)>,
    tick: usize,
) {
    let area = centered(f.area(), 104, (ops.len() as u16 + 16).min(f.area().height));
    f.render_widget(Clear, area);
    let title = if remove { " Eliminando " } else { " Actualizando " };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Span::styled(title, Style::new().fg(ACCENT).bold()))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [steps, logs, bottom] =
        Layout::vertical([Constraint::Length(ops.len() as u16 + 1), Constraint::Min(3), Constraint::Length(3)]).areas(inner);
    let step_lines: Vec<Line> = ops
        .iter()
        .map(|(op, st)| {
            let (icon, style, t) = match st {
                OpState::Pending => ("○".to_string(), Style::new().fg(DIM), String::new()),
                OpState::Running(s) => (
                    SPIN[tick % SPIN.len()].to_string(),
                    Style::new().fg(ACCENT),
                    format!("{:.0}s", s.elapsed().as_secs_f32()),
                ),
                OpState::Ok(s) => ("✓".to_string(), Style::new().fg(Color::Green), format!("{s:.1}s")),
                OpState::Err(_, s) => ("✗".to_string(), Style::new().fg(Color::Red), format!("{s:.1}s")),
            };
            let mut l = vec![
                Span::styled(format!("{icon} "), style.bold()),
                Span::raw(op.label()),
                Span::styled(format!("  {t}"), Style::new().fg(DIM)),
            ];
            if let OpState::Err(e, _) = st {
                l.push(Span::styled(format!("  {}", trunc(e, 70)), Style::new().fg(Color::Red)));
            }
            Line::from(l)
        })
        .collect();
    f.render_widget(Paragraph::new(step_lines), steps);
    let h = logs.height as usize;
    let tail: Vec<Line> = lines
        .iter()
        .skip(lines.len().saturating_sub(h))
        .map(|l| Line::from(Span::styled(trunc(l, logs.width as usize), Style::new().fg(Color::Indexed(242)))))
        .collect();
    f.render_widget(
        Paragraph::new(tail).block(
            Block::new()
                .borders(Borders::TOP)
                .border_style(Style::new().fg(Color::Indexed(238))),
        ),
        logs,
    );
    let bottom_lines = match done {
        None => vec![Line::from(Span::styled(
            "ejecutando… la salida completa se guarda en el registro",
            Style::new().fg(DIM),
        ))],
        Some((log, backup)) => {
            let ok = ops.iter().filter(|(_, s)| matches!(s, OpState::Ok(_))).count();
            let failed = ops.len() - ok;
            let mut v = vec![Line::from(vec![
                if failed == 0 {
                    Span::styled(format!("✓ {ok}/{} completados", ops.len()), Style::new().fg(Color::Green).bold())
                } else {
                    Span::styled(
                        format!("✗ {failed} con error · {ok} completados"),
                        Style::new().fg(Color::Red).bold(),
                    )
                },
                Span::styled(format!("   registro {log}"), Style::new().fg(DIM)),
            ])];
            if let Some(b) = backup {
                v.push(Line::from(Span::styled(format!("copia de seguridad {b}"), Style::new().fg(DIM))));
            }
            v.push(Line::from(vec![
                Span::styled(" enter ", Style::new().fg(Color::Black).bg(ACCENT).bold()),
                Span::raw(" cerrar y refrescar"),
            ]));
            v
        }
    };
    f.render_widget(Paragraph::new(bottom_lines), bottom);
}

fn draw_help(f: &mut Frame) {
    let area = centered(f.area(), 78, 26);
    f.render_widget(Clear, area);
    let h = |k: &str, d: &str| {
        Line::from(vec![
            Span::styled(format!("{k:<14}"), Style::new().fg(ACCENT).bold()),
            Span::raw(d.to_string()),
        ])
    };
    let s = |st: Status, d: &str| {
        Line::from(vec![
            Span::styled(format!("{} {:<10}", status_icon(st), st.label()), Style::new().fg(status_color(st))),
            Span::styled(d.to_string(), Style::new().fg(DIM)),
        ])
    };
    let mut lines = vec![
        h("↑↓ j k", "moverse            g/G inicio/fin"),
        h("tab ← → 1-7", "cambiar de vista"),
        h("espacio", "marcar / desmarcar"),
        h("a", "marcar todos los actualizables de la vista"),
        h("u", "actualizar marcados (o el actual)"),
        h("d  supr", "eliminar marcados (o el actual)"),
        h("/", "buscar por nombre, origen o id"),
        h("r", "volver a escanear"),
        h("esc", "limpiar búsqueda / marcas · salir"),
        Line::raw(""),
    ];
    let legend: Vec<Span> = AGENTS
        .iter()
        .enumerate()
        .flat_map(|(i, (_, l, n))| {
            vec![
                Span::styled(format!("{l} "), Style::new().fg(AGENT_COLORS[i % 3]).bold()),
                Span::raw(format!("{n}   ")),
            ]
        })
        .collect();
    lines.push(Line::from(legend));
    lines.push(Line::raw(""));
    for (st, d) in [
        (Status::Outdated, "hay versión nueva"),
        (Status::Removed, "ya no existe en su origen (nunca se toca)"),
        (Status::Changed, "el origen cambió, sin versión comparable"),
        (Status::Ok, "al día"),
        (Status::Floating, "npx/uvx sin versión fijada"),
        (Status::Remote, "MCP remoto"),
        (Status::Managed, "lo gestiona otro sistema"),
        (Status::Untracked, "instalación manual sin origen"),
        (Status::Unknown, "no se pudo comprobar"),
    ] {
        lines.push(s(st, d));
    }
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(ACCENT))
                .title(" ayuda ")
                .padding(Padding::uniform(1)),
        ),
        area,
    );
}

pub fn run(scanner: Scanner, agent_filter: Vec<String>) -> std::io::Result<()> {
    let (tx, rx) = channel();
    let mut app = App {
        comps: vec![],
        tab: 0,
        query: String::new(),
        marked: HashSet::new(),
        table: TableState::default(),
        mode: Mode::Browse,
        tx,
        rx,
        tick: 0,
        flash: None,
        scanner,
        agent_filter,
        scan_secs: 0.0,
    };
    app.rescan();
    let mut terminal = ratatui::init();
    let res = (|| -> std::io::Result<()> {
        loop {
            terminal.draw(|f| draw(f, &mut app))?;
            while let Ok(m) = app.rx.try_recv() {
                app.on_msg(m);
            }
            if event::poll(Duration::from_millis(80))? {
                if let Event::Key(k) = event::read()? {
                    if k.kind == KeyEventKind::Press && app.on_key(k) {
                        return Ok(());
                    }
                }
            }
            app.tick = app.tick.wrapping_add(1);
        }
    })();
    ratatui::restore();
    res
}
