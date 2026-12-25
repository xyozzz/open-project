use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Local, NaiveDate};
use eframe::egui::{self, Color32, Key, KeyboardShortcut, Modifiers, ViewportCommand};
use engine::{Project, Schedule};

use crate::files::{self, EXTENSION, Lost, Recovery};
use crate::{example, new_project};

const TABS: [&str; 6] = ["Home", "View", "Project", "Allocation", "BIM", "Format"];
const AUTOSAVE: Duration = Duration::from_secs(5);
const DATE: &str = "%d/%m/%Y";

const NEW: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const SAVE_AS: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S);

/// Something that replaces or closes the current project.
#[derive(Clone, Debug, PartialEq)]
enum Next {
    New,
    Example,
    ChooseFile,
    Open(PathBuf),
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Open,
    /// Holds the suggested file name.
    Save(String),
}

/// Shows the system's file window and waits for an answer.
type Picker = Arc<dyn Fn(Pick) -> Option<PathBuf> + Send + Sync>;

struct Picking {
    saving: bool,
    then: Option<Next>,
    answer: Receiver<Option<PathBuf>>,
}

pub struct App {
    tab: &'static str,
    project: Project,
    result: Result<Schedule, engine::Error>,
    start_text: String,
    path: Option<PathBuf>,
    unsaved: bool,

    /// Waiting for "save your changes?" to be answered.
    asking: Option<Next>,
    picking: Option<Picking>,
    picker: Picker,
    error: Option<String>,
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
            start_text: String::new(),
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

    fn show_project(&mut self, project: Project, path: Option<PathBuf>) {
        self.start_text = project.start.format(DATE).to_string();
        self.result = engine::schedule(&project);
        self.project = project;
        self.path = path;
        self.mark_saved();
    }

    fn mark_saved(&mut self) {
        self.unsaved = false;
        self.copy_due = false;
        if let Some(r) = &self.recovery {
            r.clear();
        }
    }

    /// Call after every change to the project.
    fn changed(&mut self) {
        self.result = engine::schedule(&self.project);
        self.unsaved = true;
        self.copy_due = true;
    }

    pub fn open(&mut self, path: &Path) {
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
        match self.path.clone() {
            None => self.pick(ctx, true, then),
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
            Next::ChooseFile => self.pick(ctx, false, None),
            Next::Open(path) => self.open(&path),
            Next::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    /// Opens the file window on its own thread, so this window keeps responding.
    fn pick(&mut self, ctx: &egui::Context, saving: bool, then: Option<Next>) {
        let pick = if saving { Pick::Save(file_name(&self.project.name)) } else { Pick::Open };
        let (send, answer) = channel();
        let (picker, ctx) = (self.picker.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = send.send(picker(pick));
            ctx.request_repaint();
        });
        self.picking = Some(Picking { saving, then, answer });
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
        let Some(Picking { saving, then, .. }) = self.picking.take() else { return };
        let Some(mut path) = answer else { return };
        if !saving {
            return self.open(&path);
        }
        if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case(EXTENSION)) {
            path.as_mut_os_string().push(format!(".{EXTENSION}"));
            // The file window only asked about replacing the name without the ending.
            if path.exists() {
                self.error = Some(format!("{} already exists. Pick another name.", path.display()));
                return;
            }
        }
        if self.save_to(path)
            && let Some(next) = then
        {
            self.run(ctx, next);
        }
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
            || self.error.is_some()
            || !self.lost.is_empty()
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.finish_picking(&ctx);
        self.back_up(&ctx);
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.unsaved {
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
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(if self.unsaved { "Not saved" } else { "No unsaved changes" });
                if let Some(path) = &self.path {
                    ui.weak(path.display().to_string());
                }
            });
        });
        egui::CentralPanel::default().show(ui, |ui| self.details(ui));
        self.questions(&ctx);
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let pressed = |s: &KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(s));
        // Save as comes first, because Ctrl+S also matches with Shift held.
        if pressed(&SAVE_AS) {
            self.pick(ctx, true, None);
        } else if pressed(&SAVE) {
            self.save(ctx, None);
        } else if pressed(&OPEN) {
            self.request(ctx, Next::ChooseFile);
        } else if pressed(&NEW) {
            self.request(ctx, Next::New);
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
            ui.separator();
            if item(ui, "Save", &SAVE) {
                self.save(&ctx, None);
            }
            if item(ui, "Save as…", &SAVE_AS) {
                self.pick(&ctx, true, None);
            }
            ui.separator();
            ui.add_enabled(false, egui::Button::new("Settings"))
                .on_disabled_hover_text("Coming later");
            if ui.button("Quit").clicked() {
                self.request(&ctx, Next::Quit);
            }
        });
    }

    fn details(&mut self, ui: &mut egui::Ui) {
        ui.heading("Project details");
        ui.add_space(8.0);
        egui::Grid::new("details").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            let label = ui.label("Name");
            if ui.text_edit_singleline(&mut self.project.name).labelled_by(label.id).changed() {
                self.changed();
            }
            ui.end_row();

            let label = ui.label("Start date");
            ui.horizontal(|ui| {
                let date = read_date(&self.start_text);
                let mut edit = egui::TextEdit::singleline(&mut self.start_text).desired_width(90.0);
                if date.is_none() {
                    edit = edit.text_color(Color32::RED);
                }
                if ui.add(edit).labelled_by(label.id).changed()
                    && let Some(date) = read_date(&self.start_text)
                    && date != self.project.start.date()
                {
                    self.project.start = date.and_time(self.project.start.time());
                    self.changed();
                }
                if date.is_none() {
                    ui.colored_label(Color32::RED, "Use day/month/year, like 25/12/2026");
                }
            });
            ui.end_row();

            ui.label("Tasks");
            ui.label(self.project.tasks.len().to_string());
            ui.end_row();

            ui.label("Finish date");
            match &self.result {
                Ok(_) if self.project.tasks.is_empty() => ui.label("No tasks yet"),
                Ok(s) => ui.label(s.finish.format(DATE).to_string()),
                Err(e) => ui.colored_label(Color32::RED, e.to_string()),
            };
            ui.end_row();
        });
    }

    fn questions(&mut self, ctx: &egui::Context) {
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
            self.changed();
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

fn read_date(text: &str) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(text.trim(), DATE).ok()?;
    (1950..=2200).contains(&date.year()).then_some(date)
}

/// The project name with anything Windows or Linux forbids in file names replaced.
fn file_name(name: &str) -> String {
    let safe: String =
        name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '-' } else { c }).collect();
    let safe = safe.trim_matches(|c: char| c == '.' || c.is_whitespace());
    format!("{}.{EXTENSION}", if safe.is_empty() { "Project" } else { safe })
}

fn system_picker(pick: Pick) -> Option<PathBuf> {
    let window = rfd::FileDialog::new().add_filter("Open Project", &[EXTENSION]);
    match pick {
        Pick::Open => window.pick_file(),
        Pick::Save(name) => window.set_file_name(name).save_file(),
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::{Harness, kittest::Queryable};

    use super::*;
    use crate::files::tests::TempDir;

    fn start(dir: &TempDir) -> Harness<'static, App> {
        Harness::builder()
            .with_size([900.0, 600.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(dir.0.clone()))
    }
    fn click(h: &mut Harness<App>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(4);
    }
    fn menu(h: &mut Harness<App>, item: &str) {
        click(h, "File");
        h.get_by(|n| n.label().is_some_and(|l| l.starts_with(item))).click();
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
        h.state_mut().project.name = name.into();
        h.state_mut().changed();
        h.run_steps(2);
    }

    #[test]
    fn save_then_open_again() {
        let dir = TempDir::new("ui-save");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        assert_eq!(h.state().project.tasks.len(), 6);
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
    fn dates_and_file_names() {
        assert_eq!(read_date(" 5/1/2026 "), NaiveDate::from_ymd_opt(2026, 1, 5));
        for bad in ["", "31/02/2026", "5/1/26", "2026-01-05", "tomorrow"] {
            assert_eq!(read_date(bad), None, "{bad}");
        }
        assert_eq!(file_name("Plot 3/4: \"North\""), "Plot 3-4- -North-.oplan");
        assert_eq!(file_name(" .. "), "Project.oplan");
    }
}
