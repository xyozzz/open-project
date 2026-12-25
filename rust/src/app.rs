use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use eframe::egui::{self, Color32, Key, KeyboardShortcut, Modifiers, ViewportCommand};
use engine::{CalendarId, GroupId, Project, ResourceId, Schedule, TaskId, ViewSettings};

use crate::files::{self, EXTENSION, Lost, Recovery};
use crate::chart::View;
use crate::list::{Cell, Col, Edit, Row};
use crate::mistakes::Mistake;
use crate::money::Cash;
use crate::people::{Levelling, Needs};
use crate::print::{PAPERS, open_with_system};
use crate::text::{DATE, explain, show_links};
use crate::views::{FilterDates, is_filtering, plain_view};
use crate::{example, new_project};

const TABS: [&str; 6] = ["Home", "View", "Project", "Allocation", "BIM", "Format"];
const NOTICE: Color32 = Color32::from_rgb(180, 80, 0);
const AUTOSAVE: Duration = Duration::from_secs(5);
/// How many edits can be undone. Each keeps a copy of the project.
const UNDO: usize = 50;

const NEW: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const SAVE_AS: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S);
const PRINT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::P);
const UNDO_KEY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
const REDO_KEY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
const REDO_KEY_2: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);

/// Something that replaces or closes the current project.
#[derive(Clone, Debug, PartialEq)]
enum Next {
    New,
    Example,
    BigExample,
    ChooseFile,
    Open(PathBuf),
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Open,
    Model,
    Changes,
    /// Holds the suggested file name.
    Save(String),
    /// The suggested name, with the ending it must have.
    Export(String, &'static str),
}

/// What the chosen file is for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Use {
    Open,
    Model,
    Changes,
    Save,
    Export(Export),
}

/// Other kinds of file that the job can be written to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Export {
    /// A copy for a colleague.
    Copy,
    Phone,
    Pdf,
    MsProject,
    Csv,
}

impl Export {
    fn ending(self) -> &'static str {
        match self {
            Export::Copy => EXTENSION,
            Export::Phone => "html",
            Export::Pdf => "pdf",
            Export::MsProject => "xml",
            Export::Csv => "csv",
        }
    }
}

/// Shows the system's file window and waits for an answer.
type Picker = Arc<dyn Fn(Pick) -> Option<PathBuf> + Send + Sync>;

struct Picking {
    use_: Use,
    then: Option<Next>,
    answer: Receiver<Option<PathBuf>>,
}

pub struct App {
    pub tab: &'static str,
    pub project: Project,
    /// The dates. Worked out again by every edit.
    pub result: Result<Schedule, engine::Error>,
    /// The "Comes after" text of each task.
    pub after: Vec<String>,
    /// The lines on show: tasks and groups, without what is inside closed groups.
    pub rows: Vec<Row>,
    pub closed: HashSet<GroupId>,
    /// The rows each link joins, unless one is not on show.
    pub link_rows: Vec<Option<(usize, usize)>>,
    pub view: View,
    pub settings: ViewSettings,
    pub filter_dates: FilterDates,
    /// Tasks just added or changed, which a filter does not hide straight away.
    pub keep: HashSet<TaskId>,
    pub view_name: String,
    pub new_tag: String,
    pub tags_open: bool,
    pub baseline_name: String,
    /// The dates in the baseline being compared with, and its name.
    pub baseline: HashMap<TaskId, (engine::Time, engine::Time)>,
    pub baseline_shown: Option<String>,
    /// The Allocation tab shows money, not people.
    pub money: bool,
    /// What each task costs in the plan, and what it has cost so far.
    pub costs: Vec<f64>,
    pub spent: Vec<f64>,
    pub cash: Option<Cash>,
    pub print_open: bool,
    /// Which of the paper sizes to print on.
    pub paper: usize,
    pub building: crate::building::Building,
    /// Changes from someone else, waiting for a yes or no.
    pub review: Option<crate::merge::Review>,
    pub risk_open: bool,
    pub risk: crate::risk::Answer,
    pub mistakes_open: bool,
    /// Worked out only while its window is open.
    pub mistakes: Option<Vec<Mistake>>,
    pub needs: Option<Needs>,
    /// The resource whose graph is on show.
    pub resource: Option<ResourceId>,
    pub levelling: Option<Levelling>,
    pub undo: Vec<Project>,
    pub redo: Vec<Project>,
    /// The box being typed in, so that a word is undone in one go.
    typing_in: Option<String>,

    pub cell: Cell,
    /// The other end of the selected rows. Usually the same row as `cell`.
    pub anchor: usize,
    pub editing: Option<Edit>,
    /// Bring the selected row into view.
    pub scroll: bool,
    /// Something worth saying that does not need an answer.
    pub notice: Option<String>,
    /// Keys the list has not dealt with yet, when many arrive at once.
    pub later: Vec<egui::Event>,

    pub start_text: String,
    /// The calendar being looked at.
    pub calendar: CalendarId,
    /// A new holiday as typed: first day, last day and hours.
    pub holiday: [String; 3],
    pub path: Option<PathBuf>,
    pub unsaved: bool,

    /// Waiting for "save your changes?" to be answered.
    asking: Option<Next>,
    picking: Option<Picking>,
    picker: Picker,
    pub error: Option<String>,
    lost: Vec<Lost>,
    quitting: bool,
    title: String,

    dir: PathBuf,
    recent: Vec<PathBuf>,
    recovery: Option<Recovery>,
    /// Unsaved changes are not in the recovery copy yet.
    copy_due: bool,
    last_copy: Instant,
}

impl App {
    pub fn new(dir: PathBuf) -> Self {
        let recovery_dir = dir.join("recovery");
        let lost = Recovery::find_lost(&recovery_dir);
        let recovery = Recovery::start(&recovery_dir);
        let error = recovery.as_ref().err().map(|e| {
            format!("Unsaved work cannot be backed up while you work, so save often. ({e})")
        });
        let mut app = App {
            tab: "Home",
            project: new_project(),
            result: Err(engine::Error::DateOutOfRange), // replaced just below
            after: vec![],
            link_rows: vec![],
            rows: vec![],
            closed: HashSet::new(),
            anchor: 0,
            view: View::default(),
            settings: plain_view(),
            filter_dates: FilterDates::default(),
            keep: HashSet::new(),
            view_name: String::new(),
            new_tag: String::new(),
            tags_open: false,
            baseline_name: String::new(),
            baseline: HashMap::new(),
            baseline_shown: None,
            money: false,
            costs: vec![],
            spent: vec![],
            cash: None,
            print_open: false,
            paper: 1,
            building: Default::default(),
            review: None,
            risk_open: false,
            risk: Default::default(),
            mistakes_open: false,
            mistakes: None,
            needs: None,
            resource: None,
            levelling: None,
            undo: vec![],
            redo: vec![],
            typing_in: None,
            cell: Cell { row: 0, col: Col::Name },
            editing: None,
            scroll: false,
            notice: None,
            later: vec![],
            start_text: String::new(),
            calendar: CalendarId(1),
            holiday: Default::default(),
            path: None,
            unsaved: false,
            asking: None,
            picking: None,
            picker: Arc::new(system_picker),
            error,
            lost,
            quitting: false,
            title: String::new(),
            recent: files::load_recent(&dir),
            dir,
            recovery: recovery.ok(),
            copy_due: false,
            last_copy: Instant::now(),
        };
        app.show_project(new_project(), None);
        app
    }

    fn show_project(&mut self, mut project: Project, path: Option<PathBuf>) {
        project.tidy();
        self.closed.clear();
        self.keep.clear();
        self.settings = plain_view();
        self.filter_dates = FilterDates::default();
        self.result = engine::schedule(&project);
        self.project = project;
        self.refresh();
        self.undo.clear();
        self.redo.clear();
        self.select(0, Col::Name);
        self.scroll = true;
        self.notice = None;
        self.view.fit = true;
        self.later.clear();
        self.path = path;
        self.mark_saved();
    }

    /// Updates what is worked out from the project, apart from the dates.
    fn refresh(&mut self) {
        self.start_text = self.project.start.format(DATE).to_string();
        self.after = show_links(&self.project);
        self.needs = None;
        self.mistakes = None;
        self.building.owners = None;
        self.risk = Default::default();
        self.costs = engine::costs::task_costs(&self.project);
        let tasks = self.project.tasks.iter().zip(&self.costs);
        self.spent = tasks.map(|(t, cost)| engine::costs::spent(t, *cost)).collect();
        self.check_view();
        self.refresh_baseline();
        self.refresh_rows();
        self.view.drag = None;
        self.editing = None;
        self.typing_in = None;
    }

    fn mark_saved(&mut self) {
        self.unsaved = false;
        self.copy_due = false;
        if let Some(r) = &self.recovery {
            r.clear();
        }
    }

    /// Every change to the project goes through here. One that would leave the dates
    /// impossible to work out is refused, with the reason.
    pub fn edit(&mut self, change: impl FnOnce(&mut Project)) -> Result<(), String> {
        let mut project = self.project.clone();
        change(&mut project);
        project.tidy();
        if project == self.project {
            return Ok(());
        }
        let result = engine::schedule(&project);
        // A project that was already broken can still be edited, or it could never be fixed.
        if let Err(e) = &result
            && self.result.is_ok()
        {
            return Err(explain(e, &project));
        }
        if self.undo.len() == UNDO {
            self.undo.remove(0);
        }
        self.view.fit |= project.start != self.project.start;
        self.undo.push(std::mem::replace(&mut self.project, project));
        self.redo.clear();
        self.result = result;
        self.refresh();
        self.mark_unsaved();
        Ok(())
    }

    /// Like `edit`, for changes that have no text box to show a refusal next to.
    pub fn try_edit(&mut self, change: impl FnOnce(&mut Project)) {
        if let Err(e) = self.edit(change) {
            self.notice = Some(e);
        }
    }

    /// Like `try_edit`, for a box that changes the project on every key press.
    pub fn edit_typing(&mut self, name: &str, change: impl FnOnce(&mut Project)) {
        self.notice = None;
        let same = self.typing_in.as_deref() == Some(name);
        // Making room first means that an edit always makes the history longer.
        let before = if same { self.undo.pop() } else { None };
        if self.undo.len() == UNDO {
            self.undo.remove(0);
        }
        let steps = self.undo.len();
        self.try_edit(change);
        let edited = self.undo.len() > steps;
        if let Some(before) = before {
            // Keep only the copy from before the typing began.
            if edited {
                self.undo.pop();
            }
            self.undo.push(before);
        }
        if same || edited {
            self.typing_in = Some(name.into());
        }
    }

    pub fn step_back(&mut self) {
        self.notice = None;
        self.finish_edit();
        if let Some(project) = self.undo.pop() {
            let now = self.swap_project(project);
            self.redo.push(now);
        }
    }

    pub fn step_forward(&mut self) {
        self.notice = None;
        self.finish_edit();
        if let Some(project) = self.redo.pop() {
            let now = self.swap_project(project);
            self.undo.push(now);
        }
    }

    fn swap_project(&mut self, project: Project) -> Project {
        self.view.fit |= project.start != self.project.start;
        let before = std::mem::replace(&mut self.project, project);
        self.result = engine::schedule(&self.project);
        self.refresh();
        self.mark_unsaved();
        self.scroll = true;
        before
    }

    fn mark_unsaved(&mut self) {
        self.unsaved = true;
        self.copy_due = true;
    }

    /// Files from other programs become a new project, so that the original is not changed.
    fn bring_in(&mut self, path: &Path) -> Result<(), String> {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let (project, lost) = if has_ending(path, "csv") {
            crate::sheet::read(&String::from_utf8_lossy(&bytes), &name)?
        } else {
            crate::msproject::read(&bytes)?
        };
        self.show_project(project, None);
        self.mark_unsaved();
        self.notice = Some(format!("Brought in {name}{}", left_out(&lost)));
        Ok(())
    }

    pub fn open(&mut self, path: &Path) {
        if has_ending(path, "csv") || has_ending(path, "xml") {
            if let Err(e) = self.bring_in(path) {
                self.error = Some(format!("Could not open {}: {e}", path.display()));
            }
            return;
        }
        match files::load(path) {
            Ok(project) => {
                files::add_recent(&self.dir, &mut self.recent, path);
                self.show_project(project, Some(path.to_owned()));
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn save_to(&mut self, path: PathBuf) -> bool {
        match files::save(&path, &self.project) {
            Ok(()) => {
                files::add_recent(&self.dir, &mut self.recent, &path);
                self.path = Some(path);
                self.mark_saved();
                true
            }
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }

    fn save(&mut self, ctx: &egui::Context, then: Option<Next>) {
        self.finish_edit();
        match self.path.clone() {
            None => self.pick(ctx, Use::Save, then),
            Some(path) => {
                if self.save_to(path)
                    && let Some(next) = then
                {
                    self.run(ctx, next);
                }
            }
        }
    }

    /// Does it now, or asks about unsaved changes first.
    fn request(&mut self, ctx: &egui::Context, next: Next) {
        self.finish_edit();
        if self.unsaved {
            self.asking = Some(next);
        } else {
            self.run(ctx, next);
        }
    }

    fn run(&mut self, ctx: &egui::Context, next: Next) {
        match next {
            Next::New => self.show_project(new_project(), None),
            Next::Example => self.show_project(example(), None),
            Next::BigExample => match files::big_example() {
                Ok(project) => self.show_project(project, None),
                Err(e) => self.error = Some(e),
            },
            Next::ChooseFile => self.pick(ctx, Use::Open, None),
            Next::Open(path) => self.open(&path),
            Next::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    /// Opens the file window on its own thread, so this window keeps responding.
    fn pick(&mut self, ctx: &egui::Context, use_: Use, then: Option<Next>) {
        self.finish_edit();
        let name = |ending| file_name(&self.project.name, ending);
        let pick = match use_ {
            Use::Open => Pick::Open,
            Use::Model => Pick::Model,
            Use::Changes => Pick::Changes,
            Use::Save => Pick::Save(name(EXTENSION)),
            Use::Export(Export::Copy) => Pick::Export(format!("Copy of {}", name(EXTENSION)), EXTENSION),
            Use::Export(e) => Pick::Export(name(e.ending()), e.ending()),
        };
        let (send, answer) = channel();
        let (picker, ctx) = (self.picker.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = send.send(picker(pick));
            ctx.request_repaint();
        });
        self.picking = Some(Picking { use_, then, answer });
    }

    pub fn pick_model(&mut self, ctx: &egui::Context) {
        self.pick(ctx, Use::Model, None);
    }

    fn finish_picking(&mut self, ctx: &egui::Context) {
        let Some(picking) = &self.picking else { return };
        let answer = match picking.answer.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) => {
                self.error = Some("The file window could not be opened.".into());
                None
            }
        };
        let Some(Picking { use_, then, .. }) = self.picking.take() else { return };
        let Some(mut path) = answer else { return };
        let ending = match use_ {
            Use::Open => return self.open(&path),
            Use::Model => return self.use_model(&path),
            Use::Changes => return self.bring_in_changes(&path),
            Use::Save => EXTENSION,
            Use::Export(e) => e.ending(),
        };
        if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case(ending)) {
            path.as_mut_os_string().push(format!(".{ending}"));
            // The file window only asked about replacing the name without the ending.
            if path.exists() {
                self.error = Some(format!("{} already exists. Pick another name.", path.display()));
                return;
            }
        }
        if let Use::Export(e) = use_ {
            return self.export_to(e, &path);
        }
        if self.save_to(path)
            && let Some(next) = then
        {
            self.run(ctx, next);
        }
    }

    /// Remembers it in every version that undo can go back to, as the copy is out there now.
    pub fn remember_shared(&mut self, shared: &Arc<engine::Shared>) {
        for p in self.undo.iter_mut().chain(&mut self.redo).chain([&mut self.project]) {
            p.shared.push(shared.clone());
        }
        self.mark_unsaved();
    }

    fn export_to(&mut self, export: Export, path: &Path) {
        let made = match export {
            Export::Copy => {
                match self.share_to(path) {
                    Ok(notice) => self.notice = Some(notice),
                    Err(e) => self.error = Some(e),
                }
                return;
            }
            Export::Phone => match &self.result {
                Ok(schedule) => crate::phone::page(&self.project, schedule).map(|page| {
                    let how = ". Send it to a phone and open it in the web browser. Its answers come back through File, Bring in changes";
                    (page.into_bytes(), how.into())
                }),
                Err(e) => Err(explain(e, &self.project)),
            },
            Export::Pdf => self.pdf(PAPERS[self.paper]).map(|pdf| {
                let pages = if pdf.pages == 1 { "1 page".into() } else { format!("{} pages", pdf.pages) };
                let more = match pdf.left_out {
                    0 => String::new(),
                    n => format!(". Columns that did not fit: {n}. Hide some, or use bigger paper"),
                };
                (pdf.bytes, format!(" ({pages}){more}"))
            }),
            Export::MsProject => match &self.result {
                Ok(schedule) => {
                    let (text, lost) = crate::msproject::write(&self.project, schedule);
                    Ok((text.into_bytes(), left_out(&lost)))
                }
                Err(e) => Err(explain(e, &self.project)),
            },
            Export::Csv => Ok((self.csv().into_bytes(), String::new())),
        };
        let written = made.and_then(|(bytes, more)| match files::write_whole(path, &bytes) {
            Ok(()) => Ok(format!("Made {}{more}", path.display())),
            Err(e) => Err(format!("Could not write {}: {e}", path.display())),
        });
        match written {
            Ok(notice) => self.notice = Some(notice),
            Err(e) => self.error = Some(e),
        }
    }

    fn print_window(&mut self, ctx: &egui::Context) {
        if !self.print_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Print").open(&mut open).resizable(false).default_pos([330.0, 130.0]).show(ctx, |ui| {
            ui.label("Prints the list and chart as they are now, with the same columns and filter.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Paper");
                for (i, (name, ..)) in PAPERS.iter().enumerate() {
                    ui.selectable_value(&mut self.paper, i, *name);
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Save as PDF…").clicked() {
                    self.pick(ctx, Use::Export(Export::Pdf), None);
                }
                let help = "Opens the pages in your PDF program, which can print them";
                if ui.button("Open to print").on_hover_text(help).clicked() {
                    let folder = self.dir.join("print");
                    let path = folder.join(file_name(&self.project.name, "pdf"));
                    match std::fs::create_dir_all(&folder) {
                        Ok(()) => self.export_to(Export::Pdf, &path),
                        Err(e) => self.error = Some(e.to_string()),
                    }
                    if self.error.is_none()
                        && let Err(e) = open_with_system(&path)
                    {
                        self.error = Some(format!("No program could open the pages ({e}). Use Save as PDF."));
                    }
                }
            });
        });
        self.print_open &= open;
    }

    fn back_up(&mut self, ctx: &egui::Context) {
        if !self.copy_due {
            return;
        }
        let waited = self.last_copy.elapsed();
        if waited < AUTOSAVE {
            return ctx.request_repaint_after(AUTOSAVE - waited);
        }
        self.last_copy = Instant::now();
        if let Some(r) = &self.recovery {
            match r.write(self.path.as_deref(), &self.project) {
                Ok(()) => self.copy_due = false,
                Err(e) => {
                    self.error = Some(format!("Unsaved work could not be backed up. Save now. ({e})"));
                    self.recovery = None; // say it once
                }
            }
        }
    }

    fn busy(&self) -> bool {
        self.asking.is_some()
            || self.picking.is_some()
            || self.levelling.is_some()
            || self.error.is_some()
            || !self.lost.is_empty()
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.finish_picking(&ctx);
        self.finish_levelling(Duration::ZERO);
        self.back_up(&ctx);
        let closing = ctx.input(|i| i.viewport().close_requested()) && !self.quitting;
        if closing {
            self.finish_edit();
        }
        if closing && self.unsaved {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.picking = None;
            self.asking = Some(Next::Quit);
        }
        if !self.busy() {
            self.shortcuts(&ctx);
        }

        let title =
            format!("{}{} - Open Project", if self.unsaved { "*" } else { "" }, self.project.name);
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        if self.busy() {
            ui.disable();
        }
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                self.file_menu(ui);
                for tab in TABS {
                    ui.selectable_value(&mut self.tab, tab, tab);
                }
            });
        });
        if self.tab != "Project" {
            egui::Panel::top("buttons").show(ui, |ui| {
                ui.horizontal(|ui| {
                    match self.tab {
                        "Home" => self.list_buttons(ui),
                        "View" => {
                            self.view_menus(ui);
                            ui.separator();
                            self.chart_buttons(ui);
                        }
                        "Allocation" => self.allocation_buttons(ui),
                        "Format" => self.format_buttons(ui),
                        _ => self.building_buttons(ui),
                    }
                });
                if self.tab == "View" {
                    ui.horizontal_wrapped(|ui| self.filter_bar(ui));
                }
            });
        }
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(if self.unsaved { "Not saved" } else { "No unsaved changes" });
                if let Some(path) = &self.path {
                    ui.weak(path.display().to_string());
                }
                if let (Ok(s), false) = (&self.result, self.project.tasks.is_empty()) {
                    ui.separator();
                    ui.label(format!("Job finishes {}", s.finish.format(DATE)));
                    if let Some(limit) = self.project.required_finish.filter(|_| self.is_late()) {
                        ui.colored_label(Color32::RED, format!("Late: must finish by {}", limit.format(DATE)));
                    }
                }
                if is_filtering(&self.settings) {
                    ui.separator();
                    let shown = self.rows.iter().filter(|r| r.task.is_some()).count();
                    let all = self.project.tasks.len();
                    ui.colored_label(NOTICE, format!("Filter on: showing {shown} of {all} tasks"));
                }
                if let Some(notice) = &self.notice {
                    ui.separator();
                    ui.colored_label(NOTICE, notice);
                }
            });
        });
        if self.baseline_shown != self.settings.baseline {
            self.refresh_baseline();
        }
        if self.tab == "Project" {
            self.finish_edit();
            egui::CentralPanel::default().show(ui, |ui| self.details(ui));
        } else {
            let graph = (self.tab == "Allocation").then(|| {
                let panel = egui::Panel::bottom("resources").resizable(true).default_size(190.0);
                let most = (ui.available_height() - 150.0).max(80.0);
                let panel = panel.size_range(80.0..=most).show(ui, |ui| {
                    let whole = ui.max_rect();
                    let right = self.view.canvas.map_or(whole.center().x, |c| c.body.left());
                    let left = whole.with_max_x(right - 6.0);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                        egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                            if self.money { self.money_table(ui) } else { self.resource_table(ui) }
                        });
                    });
                    whole
                });
                panel.inner
            });
            // Forget a date that was typed but not used.
            self.start_text = self.project.start.format(DATE).to_string();
            let most = (ui.available_width() - 150.0).max(200.0);
            let (rows, scrolled) = egui::Panel::left("list")
                .resizable(true)
                .default_size(700.0_f32.min(most * 0.6))
                .size_range(150.0..=most)
                .show(ui, |ui| self.list(ui))
                .inner;
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(ui.visuals().panel_fill))
                .show(ui, |ui| {
                    if self.tab == "BIM" { self.building_view(ui) } else { self.chart(ui, rows, scrolled) }
                });
            if let Some(area) = graph {
                if self.money { self.money_graph(ui, area) } else { self.resource_graph(ui, area) }
            }
        }
        if ui.is_enabled() {
            self.tags_window(&ctx);
            self.mistakes_window(&ctx);
            self.print_window(&ctx);
            self.risk_window(&ctx);
        }
        self.questions(&ctx);
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let pressed = |s: &KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(s));
        // Save as comes first, because Ctrl+S also matches with Shift held.
        if pressed(&SAVE_AS) {
            self.pick(ctx, Use::Save, None);
        } else if pressed(&SAVE) {
            self.save(ctx, None);
        } else if pressed(&PRINT) {
            self.print_open = true;
        } else if pressed(&OPEN) {
            self.request(ctx, Next::ChooseFile);
        } else if pressed(&NEW) {
            self.request(ctx, Next::New);
        } else if !ctx.text_edit_focused() {
            // A text box has its own undo while it is being typed in.
            if pressed(&REDO_KEY) || pressed(&REDO_KEY_2) {
                self.step_forward();
            } else if pressed(&UNDO_KEY) {
                self.step_back();
            }
        }
    }

    fn file_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("File", |ui| {
            let ctx = ui.ctx().clone();
            let item = |ui: &mut egui::Ui, text: &str, shortcut: &KeyboardShortcut| {
                let keys = ui.ctx().format_shortcut(shortcut);
                ui.add(egui::Button::new(text).shortcut_text(keys)).clicked()
            };
            if item(ui, "New", &NEW) {
                self.request(&ctx, Next::New);
            }
            if item(ui, "Open…", &OPEN) {
                self.request(&ctx, Next::ChooseFile);
            }
            ui.add_enabled_ui(!self.recent.is_empty(), |ui| {
                ui.menu_button("Open recent", |ui| {
                    for path in self.recent.clone() {
                        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                        let button = ui.button(name).on_hover_text(path.display().to_string());
                        if button.clicked() {
                            self.request(&ctx, Next::Open(path));
                        }
                    }
                });
            });
            if ui.button("Open example").clicked() {
                self.request(&ctx, Next::Example);
            }
            if ui.button("Open bigger example").clicked() {
                self.request(&ctx, Next::BigExample);
            }
            ui.separator();
            if item(ui, "Save", &SAVE) {
                self.save(&ctx, None);
            }
            if item(ui, "Save as…", &SAVE_AS) {
                self.pick(&ctx, Use::Save, None);
            }
            ui.menu_button("Work together", |ui| {
                if ui.button("Share a copy…").on_hover_text("For a colleague to work on at the same time as you").clicked() {
                    self.pick(&ctx, Use::Export(Export::Copy), None);
                }
                if ui.button("Page for a phone…").on_hover_text("To mark progress on site").clicked() {
                    self.pick(&ctx, Use::Export(Export::Phone), None);
                }
                if ui.button("Bring in changes…").on_hover_text("From a colleague's copy or a phone").clicked() {
                    self.pick(&ctx, Use::Changes, None);
                }
            });
            ui.menu_button("Save for other programs", |ui| {
                if ui.button("Microsoft Project (XML)…").clicked() {
                    self.pick(&ctx, Use::Export(Export::MsProject), None);
                }
                if ui.button("Spreadsheet (CSV)…").clicked() {
                    self.pick(&ctx, Use::Export(Export::Csv), None);
                }
            });
            if item(ui, "Print…", &PRINT) {
                self.print_open = true;
            }
            ui.separator();
            ui.add_enabled(false, egui::Button::new("Settings"))
                .on_disabled_hover_text("Coming later");
            if ui.button("Quit").clicked() {
                self.request(&ctx, Next::Quit);
            }
        });
    }

    fn questions(&mut self, ctx: &egui::Context) {
        self.levelling_window(ctx);
        if self.error.is_none() {
            self.review_window(ctx);
        }
        if let Some(error) = &self.error {
            let mut close = false;
            egui::Modal::new(egui::Id::unique("error")).show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label(error);
                ui.add_space(8.0);
                close = ui.button("OK").clicked();
            });
            if close {
                self.error = None;
            }
        } else if let Some(next) = self.asking.clone() {
            egui::Modal::new(egui::Id::unique("unsaved")).show(ctx, |ui| {
                ui.heading("Save your changes?");
                ui.label(format!("\"{}\" has changes that are not saved.", self.project.name));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Save changes").clicked() {
                        self.asking = None;
                        self.save(ctx, Some(next.clone()));
                    }
                    if ui.button("Don't save").clicked() {
                        self.asking = None;
                        // Quitting closes the window next, which must not ask again.
                        if next == Next::Quit {
                            self.mark_saved();
                        }
                        self.run(ctx, next.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        self.asking = None;
                    }
                });
            });
        } else if !self.lost.is_empty() {
            self.offer_lost_work(ctx);
        }
    }

    fn offer_lost_work(&mut self, ctx: &egui::Context) {
        let (mut restore, mut delete, mut later) = (None, None, false);
        egui::Modal::new(egui::Id::unique("lost")).show(ctx, |ui| {
            ui.heading("Unsaved work found");
            ui.label("Open Project did not close properly last time.");
            ui.add_space(8.0);
            egui::Grid::new("lost work").show(ui, |ui| {
                for (i, lost) in self.lost.iter().enumerate() {
                    ui.label(&lost.project.name);
                    let time = lost.time.map(|t| DateTime::<Local>::from(t).format("%d %b %H:%M"));
                    ui.weak(time.map(|t| t.to_string()).unwrap_or_default());
                    if ui.button("Restore").clicked() {
                        restore = Some(i);
                    }
                    if ui.button("Delete").clicked() {
                        delete = Some(i);
                    }
                    ui.end_row();
                }
            });
            ui.add_space(8.0);
            later = ui.button("Ask me next time").clicked();
        });
        if let Some(i) = delete {
            self.lost.remove(i).delete();
        } else if let Some(i) = restore {
            let lost = self.lost.remove(i);
            self.show_project(lost.project.clone(), lost.path.clone());
            self.mark_unsaved();
            // Only drop the old copy once the work is safely in this app's own copy.
            if let Some(r) = &self.recovery
                && r.write(self.path.as_deref(), &self.project).is_ok()
            {
                self.copy_due = false;
                lost.delete();
            }
            self.lost.clear();
        } else if later {
            self.lost.clear();
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
        // With unsaved work, the copy stays behind and is offered next time.
        if !self.unsaved
            && let Some(r) = self.recovery.take()
        {
            r.finish();
        }
    }
}

fn has_ending(path: &Path, ending: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ending))
}

/// Says what another program's file had no place for.
fn left_out(lost: &[String]) -> String {
    if lost.is_empty() { String::new() } else { format!(". Look at: {}", lost.join("; ")) }
}

/// The project name with anything Windows or Linux forbids in file names replaced.
fn file_name(name: &str, ending: &str) -> String {
    let safe: String =
        name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '-' } else { c }).collect();
    // Most systems allow 255 bytes, and saving needs some spare for its temporary file.
    let safe = &safe[..safe.floor_char_boundary(190)];
    let safe = safe.trim_matches(|c: char| c == '.' || c.is_whitespace());
    format!("{}.{ending}", if safe.is_empty() { "Project" } else { safe })
}

fn system_picker(pick: Pick) -> Option<PathBuf> {
    let window = rfd::FileDialog::new();
    let own = |w: rfd::FileDialog| w.add_filter("Open Project", &[EXTENSION]);
    match pick {
        Pick::Open => window
            .add_filter("All it can open", &[EXTENSION, "xml", "csv"])
            .add_filter("Open Project", &[EXTENSION])
            .add_filter("Microsoft Project XML", &["xml"])
            .add_filter("Spreadsheet", &["csv"])
            .pick_file(),
        Pick::Model => window.add_filter("Building model (IFC)", &["ifc"]).pick_file(),
        Pick::Changes => window
            .add_filter("A colleague's copy, or answers from a phone", &[EXTENSION, "json"])
            .pick_file(),
        Pick::Save(name) => own(window).set_file_name(name).save_file(),
        Pick::Export(name, ending) => {
            window.add_filter(ending.to_uppercase(), &[ending]).set_file_name(name).save_file()
        }
    }
}

#[cfg(test)]
pub mod tests {
    use chrono::NaiveDateTime;
    use egui_kittest::{Harness, kittest::Queryable};

    use super::*;
    use crate::files::tests::TempDir;

    pub fn start(dir: &TempDir) -> Harness<'static, App> {
        Harness::builder()
            .with_size([900.0, 600.0])
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(dir.0.clone()))
    }
    pub fn click(h: &mut Harness<App>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(4);
    }
    pub fn menu(h: &mut Harness<App>, item: &str) {
        click(h, "File");
        h.get_by(|n| n.label().is_some_and(|l| l.starts_with(item) && !["New task", "New group"].contains(&l.as_str()))).click();
        h.run_steps(4);
    }
    /// Makes the file window answer straight away.
    fn answer(h: &mut Harness<App>, path: Option<PathBuf>) {
        h.state_mut().picker = Arc::new(move |_| path.clone());
    }
    fn wait_for_picker(h: &mut Harness<App>) {
        for _ in 0..200 {
            h.step();
            if h.state().picking.is_none() {
                return h.run_steps(4);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the file window never answered");
    }
    fn rename(h: &mut Harness<App>, name: &str) {
        h.state_mut().edit(|p| p.name = name.into()).unwrap();
        h.run_steps(2);
    }

    #[test]
    fn save_then_open_again() {
        let dir = TempDir::new("ui-save");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        assert_eq!(h.state().project.tasks.len(), 6);
        click(&mut h, "Project");
        h.get_by_label("Name").focus();
        h.run_steps(2);
        h.get_by_label("Name").type_text("!");
        h.run_steps(2);
        assert!(h.state().unsaved);
        h.get_by_label("Not saved");
        let saved = h.state().project.clone();
        assert_ne!(saved.name, "Small House");

        answer(&mut h, Some(dir.0.join("house"))); // no ending typed
        menu(&mut h, "Save as");
        wait_for_picker(&mut h);
        assert!(!h.state().unsaved);
        let path = dir.0.join("house.oplan");
        assert_eq!(h.state().path.as_ref(), Some(&path));

        menu(&mut h, "New");
        assert!(h.state().project.tasks.is_empty());
        answer(&mut h, Some(path));
        menu(&mut h, "Open…");
        wait_for_picker(&mut h);
        assert_eq!(h.state().project, saved);
    }

    /// Anything not painted shows the bare window, which is black in the real app.
    #[test]
    #[ignore = "needs a graphics card"]
    fn pictures_have_no_gaps() {
        let dir = TempDir::new("gaps");
        let mut h = Harness::builder().with_size([900.0, 600.0]).build_ui_state(
            |ui, app: &mut App| {
                ui.painter().rect_filled(ui.ctx().content_rect(), 0.0, egui::Color32::from_rgb(255, 0, 255));
                app.show(ui);
            },
            App::new(dir.0.clone()),
        );
        for tab in ["Home", "View", "Project", "Allocation", "BIM", "Format"] {
            h.state_mut().tab = tab;
            h.run_steps(4);
            let picture = h.render().unwrap();
            // The test window has a border of 8 that the app is not in.
            let inside = |x: u32, y: u32| (8..892).contains(&x) && (8..592).contains(&y);
            let gaps = picture
                .enumerate_pixels()
                .filter(|(x, y, p)| inside(*x, *y) && p.0[..3] == [255, 0, 255])
                .count();
            assert_eq!(gaps, 0, "{tab}");
        }
    }

    #[test]
    fn a_colleague_works_on_a_copy() {
        let dir = TempDir::new("ui-together");
        let mut h = start(&dir);
        menu(&mut h, "Open bigger example");
        let mine = dir.0.join("mine.oplan");
        assert!(h.state_mut().save_to(mine.clone()));
        let work = |h: &mut Harness<App>, item: &str, path: &Path| {
            answer(h, Some(path.to_owned()));
            click(h, "File");
            click(h, "Work together");
            click(h, item);
            wait_for_picker(h);
        };
        work(&mut h, "Share a copy…", &mine);
        assert!(h.state().error.as_ref().unwrap().contains("your own file"));
        click(&mut h, "OK");
        let copy = dir.0.join("copy.oplan");
        work(&mut h, "Share a copy…", &copy);
        assert!(h.state().unsaved, "it has to remember the shared version");
        assert_eq!(h.state().path.as_ref(), Some(&mine), "still working on the same file");

        let other = TempDir::new("ui-together-2");
        let mut them = start(&other);
        them.state_mut().open(&copy);
        them.state_mut().edit(|p| (p.tasks[3].duration, p.tasks[4].name) = (960, "Pour".into())).unwrap();
        // They share it back, instead of only saving it.
        work(&mut them, "Share a copy…", &dir.0.join("back.oplan"));
        h.state_mut().edit(|p| (p.tasks[3].duration, p.tasks[5].cost) = (480, 7.0)).unwrap();

        work(&mut h, "Bring in changes…", &dir.0.join("back.oplan"));
        let review = h.state().review.as_ref().unwrap();
        assert_eq!(review.changes.iter().map(|c| c.clash).collect::<Vec<_>>(), [true, false]);
        click(&mut h, "Bring in ticked");
        let p = &h.state().project;
        assert_eq!((p.tasks[3].duration, p.tasks[4].name.as_str(), p.tasks[5].cost), (480, "Pour", 7.0));
        work(&mut h, "Bring in changes…", &dir.0.join("back.oplan"));
        assert!(h.state().review.is_none(), "nothing new the second time");
        h.state_mut().step_back();
        assert_ne!(h.state().project.tasks[4].name, "Pour");

        // Links that only go round in a loop when both sides are put together.
        let p = &h.state().project;
        let (a, b) = (p.tasks[1].id, p.tasks[31].id);
        let mut theirs = p.clone();
        theirs.links.retain(|l| l.to != b);
        theirs.links.push(engine::Link::new(b, a, engine::LinkKind::FinishToStart));
        theirs.links.retain(|l| l.from != a);
        if engine::schedule(&theirs).is_ok() {
            files::save(&dir.0.join("loop.oplan"), &theirs).unwrap();
            work(&mut h, "Bring in changes…", &dir.0.join("loop.oplan"));
            let review = h.state_mut().review.as_mut().unwrap();
            review.changes.iter_mut().for_each(|c| c.take = c.text == "New link");
            let before = h.state().project.clone();
            click(&mut h, "Bring in ticked");
            assert!(h.state().error.as_ref().unwrap().contains("wait for each other forever"), "{:?}", h.state().error);
            click(&mut h, "OK");
            click(&mut h, "Cancel");
            assert_eq!(h.state().project, before);
        } else {
            panic!("the test needs a job without a loop");
        }

        let page = dir.0.join("page.html");
        work(&mut h, "Page for a phone…", &page);
        assert!(std::fs::read_to_string(page).unwrap().contains("Dig foundations"));
    }

    #[test]
    fn unsaved_work_is_never_dropped_without_asking() {
        let dir = TempDir::new("ui-ask");
        let mut h = start(&dir);
        rename(&mut h, "Mine");
        menu(&mut h, "New");
        assert_eq!(h.state().project.name, "Mine");
        click(&mut h, "Cancel");
        assert!(h.state().unsaved && h.state().asking.is_none());

        // Choosing to save, then backing out of the file window, changes nothing.
        answer(&mut h, None);
        menu(&mut h, "New");
        click(&mut h, "Save changes");
        wait_for_picker(&mut h);
        assert_eq!(h.state().project.name, "Mine");
        assert!(h.state().unsaved);

        // A save that fails also keeps the work.
        answer(&mut h, Some(dir.0.join("missing/x.oplan")));
        menu(&mut h, "New");
        click(&mut h, "Save changes");
        wait_for_picker(&mut h);
        assert_eq!(h.state().project.name, "Mine");
        click(&mut h, "OK");

        answer(&mut h, Some(dir.0.join("x.oplan")));
        menu(&mut h, "New");
        click(&mut h, "Save changes");
        wait_for_picker(&mut h);
        assert_eq!(h.state().project.name, "New project");
        assert_eq!(files::load(&dir.0.join("x.oplan")).unwrap().name, "Mine");

        rename(&mut h, "Scrap");
        menu(&mut h, "Quit");
        assert!(!h.state().quitting);
        click(&mut h, "Don't save");
        assert!(h.state().quitting && !h.state().unsaved);
    }

    #[test]
    fn typed_ending_does_not_replace_another_file() {
        let dir = TempDir::new("ui-replace");
        let mut h = start(&dir);
        std::fs::write(dir.0.join("a.oplan"), "precious").unwrap();
        answer(&mut h, Some(dir.0.join("a")));
        menu(&mut h, "Save as");
        wait_for_picker(&mut h);
        assert!(h.state().error.as_ref().unwrap().contains("already exists"));
        assert_eq!(std::fs::read(dir.0.join("a.oplan")).unwrap(), b"precious");
    }

    #[test]
    fn work_comes_back_after_a_crash() {
        let dir = TempDir::new("ui-crash");
        let mut h = start(&dir);
        rename(&mut h, "Nearly lost");
        h.state_mut().last_copy -= AUTOSAVE;
        h.step();
        assert!(!h.state().copy_due);
        drop(h); // gone without on_exit, as in a crash

        let mut h = start(&dir);
        h.run_steps(2);
        click(&mut h, "Restore");
        assert_eq!(h.state().project.name, "Nearly lost");
        assert!(h.state().unsaved);
        eframe::App::on_exit(h.state_mut());
        drop(h);
        assert_eq!(App::new(dir.0.clone()).lost.len(), 1, "still unsaved, so still offered");
    }

    #[test]
    fn file_names() {
        let file_name = |name| file_name(name, EXTENSION);
        assert_eq!(file_name("Plot 3/4: \"North\""), "Plot 3-4- -North-.oplan");
        assert_eq!(file_name(" .. "), "Project.oplan");
    }

    #[test]
    fn typing_in_details_never_damages_undo() {
        let dir = TempDir::new("ui-typing");
        let mut h = start(&dir);
        let app = h.state_mut();
        for i in 0..UNDO {
            app.edit(|p| p.name = format!("Job {i}")).unwrap();
        }
        for text in ["a", "ab", "abc"] {
            app.edit_typing("name", |p| p.name = text.into());
        }
        app.step_back();
        assert_eq!(app.project.name, format!("Job {}", UNDO - 1), "a word is one step");
        app.step_back();
        assert_eq!(app.project.name, format!("Job {}", UNDO - 2), "older steps are still there");

        // The first key press is refused, the second is fine and must be undoable.
        for older in [0, UNDO] {
            app.show_project(new_project(), None);
            for i in 0..older {
                app.edit(|p| p.name = format!("Job {i}")).unwrap();
            }
            let before = app.project.clone();
            app.edit_typing("start", |p| p.start = NaiveDateTime::MAX);
            assert!(app.notice.is_some() && app.project == before);
            app.edit_typing("start", |p| p.start += chrono::TimeDelta::days(7));
            app.step_back();
            assert_eq!(app.project, before);
        }
    }

    #[test]
    fn a_refused_start_date_is_not_shown_as_if_it_was_used() {
        let dir = TempDir::new("ui-refused");
        let mut h = start(&dir);
        let near = h.state().project.start;
        h.state_mut()
            .edit(|p| {
                p.tasks.push(engine::Task::new(engine::TaskId(1), "Dig", 480));
                p.tasks[0].constraint = engine::Constraint::StartNoEarlier(near);
            })
            .unwrap();
        click(&mut h, "Project");
        h.get_by_label("Start date").focus();
        h.run_steps(2);
        for _ in 0..12 {
            h.key_press(Key::Backspace);
        }
        h.get_by_label("Start date").type_text("01/01/2199");
        h.run_steps(3);
        assert_eq!(h.state().project.start, near);
        h.get_by_label_contains("Not used");
        click(&mut h, "Home");
        assert_eq!(h.state().start_text, near.format(DATE).to_string());
    }

    #[test]
    fn print_to_a_file() {
        let dir = TempDir::new("ui-print");
        let mut h = start(&dir);
        assert!(h.state_mut().pdf(PAPERS[0]).is_err(), "nothing to print");
        menu(&mut h, "Open bigger example");
        answer(&mut h, Some(dir.0.join("plan")));
        menu(&mut h, "Print");
        click(&mut h, "A4");
        click(&mut h, "Save as PDF…");
        wait_for_picker(&mut h);
        assert!(h.state().error.is_none(), "{:?}", h.state().error);
        let pdf = std::fs::read(dir.0.join("plan.pdf")).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        let notice = h.state().notice.clone().unwrap();
        assert!(notice.contains("plan.pdf (2 pages)"), "{notice}");
        assert!(!h.state().unsaved, "printing changes nothing");
    }

    #[test]
    fn files_for_other_programs() {
        let dir = TempDir::new("ui-swap");
        let mut h = start(&dir);
        menu(&mut h, "Open bigger example");
        let count = h.state().project.tasks.len();
        for (button, name) in [("Microsoft Project (XML)…", "job.xml"), ("Spreadsheet (CSV)…", "job.csv")] {
            answer(&mut h, Some(dir.0.join("job")));
            menu(&mut h, "Save for other");
            click(&mut h, button);
            wait_for_picker(&mut h);
            assert!(h.state().error.is_none(), "{:?}", h.state().error);
            let app = h.state_mut();
            app.show_project(new_project(), None);
            app.open(&dir.0.join(name));
            assert!(app.error.is_none(), "{:?}", app.error);
            assert_eq!(app.project.tasks.len(), count, "{name}");
            // It must not be saved over the file it came from.
            assert!(app.path.is_none() && app.unsaved);
            h.state_mut().show_project(files::big_example().unwrap(), None);
            h.run_steps(3);
        }
        std::fs::write(dir.0.join("bad.xml"), "<no/>").unwrap();
        h.state_mut().open(&dir.0.join("bad.xml"));
        assert!(h.state().error.is_some());
    }

    #[test]
    fn long_project_names_still_make_a_usable_file_name() {
        let name = file_name(&"Дом ".repeat(200), EXTENSION);
        assert!(name.len() <= 200 && name.ends_with("м.oplan"), "{name}");
    }

    /// Draws the screens to look at: PICTURES=/some/folder cargo test pictures -- --ignored
    #[test]
    #[ignore = "makes pictures for a person to look at"]
    fn pictures() {
        let to = PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES is a folder"));
        let dir = TempDir::new("ui-pictures");
        let mut h = Harness::builder()
            .with_size([1300.0, 500.0])
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(dir.0.clone()));
        h.ctx.set_theme(egui::Theme::Light);
        menu(&mut h, "Open example");
        h.state_mut()
            .edit(|p| {
                p.tags.push(crate::views::new_tag(&p.tags, "Trade".into()));
                for (place, name) in [(1, "Groundworks"), (2, "Joiner"), (3, "Joiner"), (4, "Gardener")] {
                    crate::views::set_tag(p, place, engine::TagId(1), name);
                }
            })
            .unwrap();
        for tab in ["Home", "View", "Format", "Project"] {
            click(&mut h, tab);
            h.remove_cursor();
            if tab == "View" {
                let app = h.state_mut();
                app.select(1, Col::Name);
                app.anchor = 3;
                app.new_group();
                app.finish_edit();
                app.select(5, Col::Name);
                app.edit(|p| p.tasks[1].splits = vec![engine::Split { after: 960, gap: 960 }]).unwrap();
            }
            h.state_mut().tags_open = tab == "Format";
            if tab == "Format" {
                h.state_mut().settings.colour_by = Some(engine::TagId(1));
            }
            h.run_steps(5);
            h.render().unwrap().save(to.join(format!("{tab}.png"))).unwrap();
        }
        h.state_mut().unsaved = false;
        h.state_mut().tab = "Home";
        h.set_size(egui::vec2(1300.0, 1000.0));
        menu(&mut h, "Open bigger example");
        h.remove_cursor();
        h.run_steps(5);
        h.render().unwrap().save(to.join("House.png")).unwrap();
        let app = h.state_mut();
        app.save_baseline("Agreed plan".into());
        for (row, percent) in [(1, 100), (2, 100), (3, 100), (5, 100), (6, 100), (7, 60), (8, 40)] {
            app.set_done(row, percent).unwrap();
        }
        let date = app.project.start + chrono::TimeDelta::days(21);
        app.edit(|p| p.progress_date = Some(date)).unwrap();
        click(&mut h, "View");
        click(&mut h, "Saved views");
        click(&mut h, "Progress");
        h.remove_cursor();
        h.run_steps(5);
        h.render().unwrap().save(to.join("Progress.png")).unwrap();
        h.state_mut().unsaved = false;
        h.set_size(egui::vec2(1300.0, 600.0));
        menu(&mut h, "Open example");
        click(&mut h, "Allocation");
        h.remove_cursor();
        h.run_steps(5);
        h.render().unwrap().save(to.join("Allocation.png")).unwrap();
        let app = h.state_mut();
        app.save_baseline("Agreed".into());
        app.set_done(0, 100).unwrap();
        app.type_spent(0, "1500").unwrap();
        app.set_done(1, 40).unwrap();
        let date = app.project.start + chrono::TimeDelta::days(8);
        app.edit(|p| p.progress_date = Some(date)).unwrap();
        h.set_size(egui::vec2(1300.0, 700.0));
        click(&mut h, "Money");
        h.remove_cursor();
        h.run_steps(5);
        h.render().unwrap().save(to.join("Money.png")).unwrap();
        let app = h.state_mut();
        app.show_project(files::big_example().unwrap(), None);
        app.tab = "Home";
        app.risk_open = true;
        for _ in 0..300 {
            h.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        h.render().unwrap().save(to.join("Risk.png")).unwrap();
        let app = h.state_mut();
        app.risk_open = false;
        app.tab = "BIM";
        crate::building::tests::wait_for_model(&mut h);
        h.remove_cursor();
        h.run_steps(3);
        h.render().unwrap().save(to.join("Bim.png")).unwrap();
        click(&mut h, "Show on a day");
        let slider = |h: &mut Harness<App>, day| {
            h.state_mut().building.show_day(day);
            h.remove_cursor();
            h.run_steps(3);
        };
        for day in [24, 45, 66] {
            slider(&mut h, day);
            h.render().unwrap().save(to.join(format!("Bim{day}.png"))).unwrap();
        }
        let app = h.state_mut();
        app.tab = "Home";
        let mut theirs = app.project.clone();
        theirs.tasks[3].duration = 960;
        theirs.tasks[3].name = "Dig deeper foundations".into();
        theirs.tasks[9].progress = engine::Progress { percent: 50, started: Some(theirs.start), finished: None };
        theirs.tasks[14].notes = "Tiles come on Tuesday".into();
        theirs.tasks.push(crate::list::new_task(&theirs, "Paint the gate"));
        let base = app.project.clone();
        app.project.tasks[3].duration = 480;
        app.review = Some(crate::merge::compare(&base, &app.project, &theirs, "Copy of House.oplan".into()));
        h.run_steps(3);
        h.render().unwrap().save(to.join("Together.png")).unwrap();
        h.state_mut().review = None;
        let page = crate::phone::page(&h.state().project, h.state().result.as_ref().unwrap()).unwrap();
        std::fs::write(to.join("phone.html"), page).unwrap();
        let app = h.state_mut();
        app.show_project(example(), None);
        app.tab = "BIM";
        crate::building::tests::wait_for_model(&mut h);
        click(&mut h, "Show on a day");
        h.state_mut().building.show_day(9);
        h.remove_cursor();
        h.run_steps(3);
        h.render().unwrap().save(to.join("BimSmall.png")).unwrap();
        for (name, project) in [("house", files::big_example().unwrap()), ("small", example())] {
            let app = h.state_mut();
            app.show_project(project, None);
            app.tab = "Home";
            app.edit(|p| p.tasks[0].name = "Расчистка 工地 ✔ site".into()).unwrap();
            std::fs::write(to.join(format!("{name}.pdf")), app.pdf(PAPERS[1]).unwrap().bytes).unwrap();
        }
    }

    /// Prints the times; the limits are loose, as other work slows the computer down.
    #[test]
    fn speed_10_000_tasks_in_groups() {
        use engine::{Group, Item, Line, Link, LinkKind, Task, TaskId};
        let dir = TempDir::new("ui-speed");
        let mut h = start(&dir);
        h.state_mut()
            .edit(|p| {
                let mut lines = vec![];
                for i in 0..10_000_u64 {
                    if i % 20 == 0 {
                        p.groups.push(Group { id: GroupId(i), name: format!("Area {i}"), parent: None });
                        lines.push(Line { item: Item::Group(GroupId(i)), depth: 0 });
                    }
                    p.tasks.push(Task::new(TaskId(i), format!("Job {i}"), 960));
                    lines.push(Line { item: Item::Task(TaskId(i)), depth: 1 });
                    for back in [1, 20, 45].into_iter().filter(|b| *b <= i && i % 200 != 0) {
                        p.links.push(Link::new(TaskId(i - back), TaskId(i), LinkKind::FinishToStart));
                    }
                }
                p.set_lines(&lines);
            })
            .unwrap();
        h.run_steps(5);
        let mut time = |what: &str, limit: u64, act: &mut dyn FnMut(&mut Harness<App>)| {
            let began = Instant::now();
            for _ in 0..5 {
                act(&mut h);
            }
            let took = began.elapsed() / 5;
            println!("{what}: {took:?}");
            assert!(took < Duration::from_millis(limit), "{what} took {took:?}");
        };
        let mut days = 960;
        time("one edit", 500, &mut |h| {
            days += 480;
            h.state_mut().edit(|p| p.tasks[5].duration = days).unwrap();
        });
        time("moving a line", 500, &mut |h| h.state_mut().move_task(true));
        time("one frame", 250, &mut |h| h.step());
        time("one frame of the whole job", 250, &mut |h| {
            h.state_mut().view.fit = true;
            h.step();
        });
        time("recovery copy", 1500, &mut |h| {
            let app = h.state();
            app.recovery.as_ref().unwrap().write(None, &app.project).unwrap();
        });
    }
}
