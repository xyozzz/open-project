//! The task list: a table you type into, like a spreadsheet.

use chrono::NaiveTime;
use eframe::egui::{self, Color32, Event, EventFilter, Key, Modifiers, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use engine::{Constraint, Driver, Project, Task, TaskId, Warning};

use crate::app::App;
use crate::text::{
    DATE, Units, explain, read_date, read_duration, read_links, show_duration,
};

pub const ROW: f32 = 24.0;
/// The column titles, as tall as the chart's two rows of dates.
pub const HEADER: f32 = 36.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Col {
    Name,
    Duration,
    Start,
    Finish,
    After,
    Spare,
}

impl Col {
    const ALL: [Col; 6] =
        [Col::Name, Col::Duration, Col::Start, Col::Finish, Col::After, Col::Spare];

    fn title(self) -> &'static str {
        match self {
            Col::Name => "Task",
            Col::Duration => "Duration",
            Col::Start => "Start",
            Col::Finish => "Finish",
            Col::After => "Comes after",
            Col::Spare => "Spare time",
        }
    }
    fn help(self) -> &'static str {
        match self {
            Col::Name => "What the task is called",
            Col::Duration => "Working time: 5 or 5d is days, 2w weeks, 4h hours, 30m minutes. 0 is a milestone",
            Col::Start => "Worked out for you. Type a date to stop the task starting before it, or clear it to undo that",
            Col::Finish => "Worked out for you",
            Col::After => "Row numbers this task waits for, like 2, 3.\n3SS starts with task 3, 3FF finishes with it, 3FS+2d waits 2 days after it",
            Col::Spare => "How late the task can run before the whole job is late",
        }
    }
    fn can_edit(self) -> bool {
        !matches!(self, Col::Finish | Col::Spare)
    }
}

/// The selected cell. The row after the last task is blank, for adding one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub row: usize,
    pub col: Col,
}

pub struct Edit {
    text: String,
    original: String,
    error: Option<String>,
    /// The text box has been on screen, so has had the keyboard.
    shown: bool,
    /// Shown faintly while the box is empty.
    hint: &'static str,
}

fn grid_id() -> egui::Id {
    egui::Id::unique("task list")
}
fn editor_id() -> egui::Id {
    egui::Id::unique("task list editor")
}

fn new_task(project: &Project, name: &str) -> Task {
    let last = project.tasks.iter().map(|t| t.id.0).max().unwrap_or(0);
    let day = Units::of(project, None).day();
    Task::new(TaskId(last.saturating_add(1)), name, day)
}

fn constraint_help(constraint: Constraint) -> Option<String> {
    let (text, time) = match constraint {
        Constraint::Asap => return None,
        Constraint::Alap => return Some("Set to go as late as possible".into()),
        Constraint::StartNoEarlier(t) => ("Set to not start before", t),
        Constraint::FinishNoEarlier(t) => ("Set to not finish before", t),
        Constraint::StartNoLater(t) => ("Must start by", t),
        Constraint::FinishNoLater(t) => ("Must finish by", t),
        Constraint::MustStart(t) => ("Locked to start on", t),
        Constraint::MustFinish(t) => ("Locked to finish on", t),
    };
    Some(format!("{text} {}", time.format(DATE)))
}

impl App {
    fn cell_text(&self, row: usize, col: Col) -> String {
        let Some(task) = self.project.tasks.get(row) else { return String::new() };
        let units = Units::of(&self.project, task.calendar);
        let dates = self.result.as_ref().ok().and_then(|s| s.tasks.get(&task.id));
        match col {
            Col::Name => task.name.clone(),
            Col::Duration => show_duration(task.duration as i64, units),
            Col::After => self.after[row].clone(),
            Col::Start => dates.map(|d| d.start.format(DATE).to_string()).unwrap_or_default(),
            Col::Finish => dates.map(|d| d.finish.format(DATE).to_string()).unwrap_or_default(),
            Col::Spare => dates.map(|d| show_duration(d.total_float, units)).unwrap_or_default(),
        }
    }

    fn set_cell(&mut self, row: usize, col: Col, text: &str) -> Result<(), String> {
        let text = text.trim();
        let Some(task) = self.project.tasks.get(row) else {
            if text.is_empty() {
                return Ok(());
            }
            let task = new_task(&self.project, text);
            return self.edit(|p| p.tasks.push(task));
        };
        match col {
            Col::Name if text.is_empty() => Err("A task needs a name".into()),
            Col::Name => self.edit(|p| p.tasks[row].name = text.into()),
            Col::Duration => {
                let duration = read_duration(text, Units::of(&self.project, task.calendar))
                    .ok_or("Type a length like 5d, 2w, 4h or 1d 4h")?;
                self.edit(|p| p.tasks[row].duration = duration)
            }
            Col::Start if text.is_empty() => {
                self.edit(|p| p.tasks[row].constraint = Constraint::Asap)
            }
            Col::Start => {
                let date = read_date(text).ok_or("Use day/month/year, like 25/12/2026")?;
                self.set_start(row, date)
            }
            Col::After => {
                let (id, links) = (task.id, read_links(&self.project, row, text)?);
                self.edit(|p| {
                    p.links.retain(|l| l.to != id);
                    p.links.extend(links);
                })
            }
            Col::Finish | Col::Spare => Ok(()),
        }
    }

    pub fn set_start(&mut self, row: usize, date: chrono::NaiveDate) -> Result<(), String> {
        let constraint = match self.project.tasks[row].constraint {
            Constraint::MustStart(t) => Constraint::MustStart(date.and_time(t.time())),
            // Midnight, so that it works whatever time the calendar's day starts.
            _ => Constraint::StartNoEarlier(date.and_time(NaiveTime::MIN)),
        };
        self.edit(|p| p.tasks[row].constraint = constraint)?;
        self.notice = self.why_not_on(row, date);
        Ok(())
    }

    /// Explains a start date that is not the one asked for.
    fn why_not_on(&self, row: usize, asked: chrono::NaiveDate) -> Option<String> {
        let task = &self.project.tasks[row];
        let dates = self.result.as_ref().ok()?.tasks.get(&task.id)?;
        if dates.start.date() == asked {
            return None;
        }
        let waits = dates.drivers.iter().any(|d| matches!(d, Driver::Link(_)));
        let why = if asked < self.project.start.date() && !waits {
            "the project does not start before then"
        } else if dates.drivers.contains(&Driver::Constraint) {
            "nobody works on the date you typed"
        } else {
            "it has to wait for the tasks it comes after"
        };
        Some(format!("\"{}\" starts on {} because {why}", task.name, dates.start.format(DATE)))
    }

    fn begin_edit(&mut self, text: Option<String>) {
        if self.cell.row >= self.project.tasks.len() {
            self.cell = Cell { row: self.project.tasks.len(), col: Col::Name };
        }
        if !self.cell.col.can_edit() {
            return;
        }
        let original = self.cell_text(self.cell.row, self.cell.col);
        self.scroll = true;
        self.editing = Some(Edit {
            text: text.unwrap_or_else(|| original.clone()),
            original,
            error: None,
            shown: false,
            hint: "",
        });
    }

    /// Puts what was typed into the project. If it makes no sense, the text box stays open.
    fn commit(&mut self) -> bool {
        let Some(edit) = self.editing.take() else { return true };
        if edit.text == edit.original {
            return true;
        }
        self.notice = None;
        match self.set_cell(self.cell.row, self.cell.col, &edit.text) {
            Ok(()) => true,
            Err(e) => {
                self.editing = Some(Edit { error: Some(e), ..edit });
                false
            }
        }
    }

    /// Ends typing before doing something else. Text that makes no sense is dropped.
    pub fn finish_edit(&mut self) {
        if !self.commit()
            && let Some(Edit { text, error: Some(error), .. }) = self.editing.take()
        {
            self.notice = Some(format!("\"{text}\" was not used. {error}"));
        }
    }

    pub fn insert_task(&mut self) {
        self.finish_edit();
        let row = self.cell.row;
        self.cell.col = Col::Name;
        if row < self.project.tasks.len() {
            let task = new_task(&self.project, "New task");
            self.try_edit(|p| p.tasks.insert(row, task));
        }
        self.begin_edit(None);
        if let Some(edit) = &mut self.editing {
            // Left empty, nothing changes and the task keeps this name.
            edit.text.clear();
            edit.original.clear();
            edit.hint = "New task";
        }
    }

    pub fn delete_task(&mut self) {
        self.finish_edit();
        let row = self.cell.row;
        let Some(id) = self.project.tasks.get(row).map(|t| t.id) else { return };
        self.try_edit(|p| {
            p.tasks.remove(row);
            p.links.retain(|l| l.from != id && l.to != id);
        });
    }

    pub fn move_task(&mut self, down: bool) {
        self.finish_edit();
        let row = self.cell.row;
        let to = if down { row + 1 } else { row.wrapping_sub(1) };
        if row.max(to) < self.project.tasks.len() {
            self.try_edit(|p| p.tasks.swap(row, to));
            self.cell.row = to;
            self.scroll = true;
        }
    }

    pub fn list_buttons(&mut self, ui: &mut egui::Ui) {
        let (row, count) = (self.cell.row, self.project.tasks.len());
        let button = |ui: &mut egui::Ui, on: bool, text: &str, help: &str| {
            ui.add_enabled(on, egui::Button::new(text)).on_hover_text(help).clicked()
        };
        if button(ui, true, "New task", "Adds a task above the selected one (Insert)") {
            self.insert_task();
        }
        if button(ui, row < count, "Delete task", "Deletes the selected task (Delete)") {
            self.delete_task();
        }
        if button(ui, row > 0 && row < count, "Move up", "Ctrl+Up") {
            self.move_task(false);
        }
        if button(ui, row + 1 < count, "Move down", "Ctrl+Down") {
            self.move_task(true);
        }
        ui.separator();
        if button(ui, !self.undo.is_empty(), "Undo", "Ctrl+Z") {
            self.step_back();
        }
        if button(ui, !self.redo.is_empty(), "Redo", "Ctrl+Y") {
            self.step_forward();
        }
    }

    fn go(&mut self, rows: isize, cols: isize) {
        let col = Col::ALL.iter().position(|c| *c == self.cell.col).unwrap_or(0);
        let col = col.saturating_add_signed(cols).min(Col::ALL.len() - 1);
        let row = self.cell.row.saturating_add_signed(rows).min(self.project.tasks.len());
        self.cell = Cell { row, col: Col::ALL[col] };
        self.scroll = true;
    }

    /// Tab goes through the cells that can be typed in, then on to the next row.
    fn tab(&mut self, back: bool) {
        loop {
            let before = self.cell;
            self.go(0, if back { -1 } else { 1 });
            if self.cell == before {
                let row = if back { before.row.wrapping_sub(1) } else { before.row + 1 };
                if row > self.project.tasks.len() {
                    return;
                }
                self.cell = Cell { row, col: if back { Col::Spare } else { Col::Name } };
            }
            if self.cell.col.can_edit() {
                return;
            }
        }
    }

    /// If the app was slow, one frame can hold several words with Enter or Tab between them.
    /// This leaves only as many keys as can be dealt with in order, and keeps the rest.
    fn hold_back_keys(&mut self, ctx: &egui::Context) {
        let mut waiting = std::mem::take(&mut self.later);
        ctx.input_mut(|i| {
            waiting.append(&mut i.events);
            let (mut typed, mut full) = (false, false);
            for event in waiting {
                let (text, step) = match &event {
                    Event::Text(_) | Event::Paste(_) => (true, false),
                    Event::Key { key, pressed: true, .. } => {
                        (false, matches!(key, Key::Enter | Key::Tab | Key::Insert))
                    }
                    _ => {
                        i.events.push(event);
                        continue;
                    }
                };
                full |= step && typed;
                if full {
                    self.later.push(event);
                } else {
                    i.events.push(event);
                }
                typed |= text;
                full |= step;
            }
        });
        if !self.later.is_empty() {
            ctx.request_repaint();
        }
    }

    /// Keys pressed while a cell is selected but not being typed in.
    fn list_keys(&mut self, ctx: &egui::Context) {
        let focused = ctx.memory(|m| m.has_focus(grid_id()));
        let waiting = self.editing.as_ref().is_some_and(|e| !e.shown);
        if !focused && !waiting {
            return;
        }
        if self.editing.is_none() {
            let count = |m: Modifiers, k: Key| {
                ctx.input_mut(|i| i.count_and_consume_key(m, k)) as isize
            };
            let page = 15;
            for (modifiers, key, down) in
                [(Modifiers::COMMAND, Key::ArrowUp, false), (Modifiers::COMMAND, Key::ArrowDown, true)]
            {
                for _ in 0..count(modifiers, key) {
                    self.move_task(down);
                }
            }
            let rows = count(Modifiers::NONE, Key::ArrowDown) - count(Modifiers::NONE, Key::ArrowUp)
                + page * (count(Modifiers::NONE, Key::PageDown) - count(Modifiers::NONE, Key::PageUp));
            let cols =
                count(Modifiers::NONE, Key::ArrowRight) - count(Modifiers::NONE, Key::ArrowLeft);
            if rows != 0 || cols != 0 {
                self.go(rows, cols);
            }
            // Shift comes first, because plain Tab also matches with Shift held.
            for _ in 0..count(Modifiers::SHIFT, Key::Tab) {
                self.tab(true);
            }
            for _ in 0..count(Modifiers::NONE, Key::Tab) {
                self.tab(false);
            }
            if count(Modifiers::NONE, Key::Home) > 0 {
                self.go(isize::MIN, 0);
            }
            if count(Modifiers::NONE, Key::End) > 0 {
                self.go(isize::MAX, 0);
            }
            if count(Modifiers::NONE, Key::Delete) > 0 {
                self.delete_task();
            }
            if count(Modifiers::NONE, Key::Insert) > 0 {
                return self.insert_task();
            }
            if count(Modifiers::NONE, Key::Enter) + count(Modifiers::NONE, Key::F2) > 0 {
                return self.begin_edit(None);
            }
        }
        // Typing starts straight away. The text is taken here because the text box only
        // gets the keyboard once it is on screen.
        let mut typed = String::new();
        ctx.input_mut(|i| {
            i.events.retain(|event| {
                if let Event::Text(t) | Event::Paste(t) = event {
                    typed.extend(t.chars().map(|c| if c.is_control() { ' ' } else { c }));
                    return false;
                }
                true
            })
        });
        if typed.is_empty() {
            return;
        }
        match &mut self.editing {
            Some(edit) => edit.text.push_str(&typed),
            None => self.begin_edit(Some(typed)),
        }
    }

    pub fn focus_list(&self, ctx: &egui::Context) {
        ctx.memory_mut(|m| m.request_focus(grid_id()));
    }

    /// Returns where the rows are on the screen and how far they are scrolled down.
    pub fn list(&mut self, ui: &mut egui::Ui) -> (egui::Rect, f32) {
        let ctx = ui.ctx().clone();
        self.cell.row = self.cell.row.min(self.project.tasks.len());
        if let Err(e) = &self.result {
            ui.colored_label(Color32::RED, explain(e, &self.project));
        }
        let grid = ui.interact(ui.max_rect(), grid_id(), Sense::focusable_noninteractive());
        grid.widget_info(|| {
            egui::WidgetInfo::labeled(egui::accesskit::Role::Group, true, "Task list")
        });
        if ui.is_enabled() {
            if ctx.memory(|m| m.focused().is_none()) && self.editing.is_none() {
                grid.request_focus();
            }
            let filter = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            ctx.memory_mut(|m| m.set_focus_lock_filter(grid_id(), filter));
            self.hold_back_keys(&ctx);
            self.list_keys(&ctx);
        }

        let area = egui::ScrollArea::horizontal().auto_shrink(false);
        area.show(ui, |ui| self.table(ui, &grid)).inner
    }

    fn table(&mut self, ui: &mut egui::Ui, grid: &egui::Response) -> (egui::Rect, f32) {
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .cell_margin(egui::Margin::symmetric(4, 0))
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .resizable(true)
            .auto_shrink([true, false])
            .animate_scrolling(false)
            .column(Column::exact(44.0))
            .column(Column::initial(170.0).at_least(80.0).clip(true))
            .column(Column::initial(70.0).at_least(50.0).clip(true))
            .column(Column::initial(90.0).at_least(50.0).clip(true))
            .column(Column::initial(90.0).at_least(50.0).clip(true))
            .column(Column::initial(100.0).at_least(50.0).clip(true))
            .column(Column::initial(80.0).at_least(50.0).clip(true));
        if std::mem::take(&mut self.scroll) {
            table = table.scroll_to_row(self.cell.row, None);
        } else if let Some(offset) = self.view.scroll_to.take() {
            table = table.vertical_scroll_offset(offset);
        }
        let was_shown = self.editing.as_ref().is_some_and(|e| e.shown);
        let mut still_shown = false;
        let mut clicked = None;
        let output = table
            .header(HEADER, |mut header| {
                header.col(|_| {});
                for col in Col::ALL {
                    header.col(|ui| {
                        ui.strong(col.title()).on_hover_text(col.help());
                    });
                }
            })
            .body(|body| {
                body.rows(ROW, self.project.tasks.len() + 1, |mut row| {
                    let r = row.index();
                    row.set_selected(r == self.cell.row);
                    row.col(|ui| {
                        let response = ui.interact(ui.max_rect(), ui.scope_id().with("cell"), Sense::click());
                        if r < self.project.tasks.len() {
                            ui.weak((r + 1).to_string());
                        }
                        if response.clicked() {
                            clicked = Some((Cell { row: r, col: Col::Name }, false));
                        }
                    });
                    for col in Col::ALL {
                        let cell = Cell { row: r, col };
                        row.col(|ui| {
                            if cell == self.cell && self.editing.is_some() {
                                still_shown = true;
                                self.editor(ui);
                                return;
                            }
                            let response =
                                ui.interact(ui.max_rect(), ui.scope_id().with("cell"), Sense::click());
                            // A quick click elsewhere just before makes egui call it a triple.
                            if response.double_clicked() || response.triple_clicked() {
                                clicked = Some((cell, true));
                            } else if response.clicked() {
                                clicked = Some((cell, false));
                            }
                            self.draw_cell(ui, cell, response);
                        });
                    }
                });
            });
        if was_shown && !still_shown {
            self.finish_edit(); // scrolled out of sight
        }
        if let Some((cell, double)) = clicked {
            self.finish_edit();
            self.cell = cell;
            grid.request_focus();
            if double {
                self.begin_edit(None);
            }
        }
        (output.inner_rect, output.state.unclamped_offset().y)
    }

    fn draw_cell(&self, ui: &mut egui::Ui, cell: Cell, response: egui::Response) {
        if cell == self.cell {
            let stroke = ui.visuals().selection.stroke;
            ui.painter().rect_stroke(ui.max_rect(), 0.0, stroke, egui::StrokeKind::Inside);
        }
        let Some(task) = self.project.tasks.get(cell.row) else {
            if cell.col == Col::Name {
                ui.add(egui::Label::new(RichText::new("Type here to add a task").weak()).selectable(false));
            }
            return;
        };
        let mut text = RichText::new(self.cell_text(cell.row, cell.col));
        let mut help = vec![];
        if let Ok(schedule) = &self.result {
            if cell.col == Col::Spare && schedule.tasks.get(&task.id).is_some_and(|d| d.critical) {
                text = text.color(Color32::RED);
                help.push("If this task is late, the whole job is late".to_owned());
            }
            if cell.col == Col::Start {
                for warning in &schedule.warnings {
                    help.push(match warning {
                        Warning::ConstraintBroken(id) if *id == task.id => {
                            "The other tasks make the date below impossible".into()
                        }
                        Warning::LockedOutsideWork(id) if *id == task.id => {
                            "Nobody works at the time below, so the nearest working time is used".into()
                        }
                        Warning::DeadlineMissed(id) if *id == task.id => {
                            "This task misses its deadline".into()
                        }
                        _ => continue,
                    });
                }
                if !help.is_empty() {
                    text = text.color(Color32::RED);
                }
                if let Some(set) = constraint_help(task.constraint) {
                    text = RichText::new(format!("{} *", text.text())).color(if help.is_empty() {
                        ui.visuals().text_color()
                    } else {
                        Color32::RED
                    });
                    help.push(set);
                }
            }
        }
        ui.add(egui::Label::new(text).truncate().selectable(false));
        if !help.is_empty() {
            response.on_hover_text(help.join("\n"));
        }
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        let Some(edit) = &mut self.editing else { return };
        if !edit.shown {
            // Forget the cursor from the last cell, so that it starts at the end of the text.
            let end = egui::text::CCursor::new(edit.text.chars().count());
            let mut state = egui::text_edit::TextEditState::default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), editor_id());
        }
        let mut text_box = egui::TextEdit::singleline(&mut edit.text)
            .id(editor_id())
            .hint_text(edit.hint)
            .lock_focus(true)
            .desired_width(f32::INFINITY);
        if edit.error.is_some() {
            text_box = text_box.text_color(Color32::RED);
        }
        let response = ui.add(text_box);
        if response.changed() {
            edit.error = None;
        }
        let lost = edit.shown && !response.has_focus();
        if !edit.shown {
            edit.shown = true;
            response.request_focus();
        }
        if let Some(error) = &edit.error {
            response.show_tooltip_text(error);
        }

        let (escape, enter, tab, shift) = ui.input(|i| {
            let pressed = |key| i.key_pressed(key);
            (pressed(Key::Escape), pressed(Key::Enter), pressed(Key::Tab), i.modifiers.shift)
        });
        let to_grid = |ui: &egui::Ui| ui.memory_mut(|m| m.request_focus(grid_id()));
        if escape {
            self.editing = None;
            to_grid(ui);
        } else if enter || tab {
            if !self.commit() {
                response.request_focus();
                return;
            }
            to_grid(ui);
            if enter {
                self.go(1, 0);
            } else {
                self.tab(shift);
            }
        } else if lost {
            self.finish_edit();
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::{Harness, kittest::Queryable};
    use engine::LinkKind;

    use super::*;
    use crate::app::tests::{click, menu, start};
    use crate::files::tests::TempDir;

    fn press(h: &mut Harness<App>, key: Key) {
        h.key_press(key);
        h.run_steps(3);
    }
    fn press_with(h: &mut Harness<App>, modifiers: Modifiers, key: Key) {
        h.key_press_modifiers(modifiers, key);
        h.run_steps(3);
    }
    /// One key at a time, a frame each, as a person would.
    fn type_text(h: &mut Harness<App>, text: &str) {
        for c in text.chars() {
            h.event(Event::Text(c.to_string()));
            h.step();
        }
        h.run_steps(2);
    }
    fn select(h: &mut Harness<App>, row: usize, col: Col) {
        h.state_mut().cell = Cell { row, col };
        h.run_steps(2);
    }
    fn names(h: &Harness<App>) -> Vec<String> {
        h.state().project.tasks.iter().map(|t| t.name.clone()).collect()
    }
    fn example(dir: &TempDir) -> Harness<'static, App> {
        let mut h = start(dir);
        menu(&mut h, "Open example");
        h
    }

    #[test]
    fn a_whole_job_can_be_typed_without_the_mouse() {
        let dir = TempDir::new("list-type");
        let mut h = start(&dir);
        h.run_steps(2);
        for line in [["Dig", "2", "", ""], ["Pour concrete", "1d 4h", "", "1"], ["Done", "0", "", "2FS+1d"]] {
            for text in line {
                type_text(&mut h, text);
                press(&mut h, Key::Tab);
            }
        }
        assert_eq!(names(&h), ["Dig", "Pour concrete", "Done"]);
        let app = h.state();
        assert_eq!(app.project.tasks.iter().map(|t| t.duration).collect::<Vec<_>>(), [960, 720, 0]);
        assert_eq!(app.after, ["", "1", "2FS+1d"]);
        assert!(app.project.tasks.iter().all(|t| t.constraint == Constraint::Asap));
        assert_eq!(app.cell, Cell { row: 3, col: Col::Name });

        // Enter goes down, so a list of names is just name, Enter, name, Enter.
        for name in ["Paint", "Clean"] {
            type_text(&mut h, name);
            press(&mut h, Key::Enter);
        }
        assert_eq!(names(&h)[3..], ["Paint", "Clean"]);
    }

    #[test]
    fn nothing_is_lost_when_keys_arrive_in_one_frame() {
        let dir = TempDir::new("list-fast");
        let mut h = start(&dir);
        h.run_steps(2);
        for c in ["R", "o", "o", "f"] {
            h.event(Event::Text(c.into()));
        }
        press(&mut h, Key::Enter);
        assert_eq!(names(&h), ["Roof"]);
    }

    #[test]
    fn mistakes_are_refused_with_a_reason() {
        let dir = TempDir::new("list-wrong");
        let mut h = example(&dir);
        let before = h.state().project.clone();
        for (row, col, text, why) in [
            (0, Col::After, "4", "wait for each other forever"),
            (0, Col::After, "1", "cannot come after itself"),
            (3, Col::After, "3, 3", "listed twice"),
            (0, Col::After, "77", "no task 77"),
            (0, Col::Duration, "soon", "Type a length"),
            (0, Col::Duration, "9999w", "too far"),
            (0, Col::Start, "31/02/2026", "day/month/year"),
        ] {
            select(&mut h, row, col);
            type_text(&mut h, text);
            press(&mut h, Key::Enter);
            let edit = h.state().editing.as_ref().expect("stays open to be fixed");
            assert_eq!(edit.text, text);
            assert!(edit.error.as_ref().unwrap().contains(why), "{:?}", edit.error);
            type_text(&mut h, "z"); // still has the keyboard
            assert_eq!(h.state().editing.as_ref().unwrap().text, format!("{text}z"));
            press(&mut h, Key::Escape);
            assert!(h.state().editing.is_none());
        }
        assert_eq!(h.state().project, before);

        // Clicking away drops it, but says so.
        select(&mut h, 0, Col::Duration);
        type_text(&mut h, "soon");
        click(&mut h, "Garden");
        assert!(h.state().editing.is_none());
        assert!(h.state().notice.as_ref().unwrap().contains("\"soon\" was not used"));
        assert_eq!(h.state().project, before);
        assert_eq!(h.state().cell, Cell { row: 4, col: Col::Name });
    }

    #[test]
    fn typed_start_dates() {
        let dir = TempDir::new("list-start");
        let mut h = example(&dir);
        let monday = h.state().project.start.date();
        let day = |n: u64| monday + chrono::Days::new(n);
        let start_of = |h: &Harness<App>, row: usize| {
            let app = h.state();
            app.result.as_ref().unwrap().tasks[&app.project.tasks[row].id].start.date()
        };
        let enter = |h: &mut Harness<App>, row: usize, text: &str| {
            select(h, row, Col::Start);
            press(h, Key::F2);
            h.state_mut().editing.as_mut().unwrap().text = text.into();
            press(h, Key::Enter);
        };
        // Opening a worked-out date and pressing Enter does not pin it.
        select(&mut h, 4, Col::Start);
        press(&mut h, Key::Enter);
        press(&mut h, Key::Enter);
        assert_eq!(h.state().project.tasks[4].constraint, Constraint::Asap);

        enter(&mut h, 4, &day(9).format(DATE).to_string());
        assert_eq!(start_of(&h, 4), day(9));
        assert_eq!(h.state().notice, None);
        enter(&mut h, 4, &day(12).format(DATE).to_string()); // a Saturday
        assert_eq!(start_of(&h, 4), day(14));
        assert!(h.state().notice.as_ref().unwrap().contains("nobody works"));
        enter(&mut h, 3, &day(1).format(DATE).to_string());
        assert!(h.state().notice.as_ref().unwrap().contains("has to wait"));
        enter(&mut h, 0, &day(0).pred_opt().unwrap().format(DATE).to_string());
        assert!(h.state().notice.as_ref().unwrap().contains("does not start before"));
        enter(&mut h, 4, "");
        assert_eq!(start_of(&h, 4), day(2));
    }

    #[test]
    fn insert_move_delete_and_undo() {
        let dir = TempDir::new("list-undo");
        let mut h = example(&dir);
        let original = h.state().project.clone();
        select(&mut h, 1, Col::Duration);
        press(&mut h, Key::Insert);
        type_text(&mut h, "Fence");
        press(&mut h, Key::Enter);
        assert_eq!(names(&h)[..3], ["Site setup", "Fence", "Foundations"]);
        assert_eq!(h.state().after[2..4], ["1", "3"], "links follow their tasks");

        select(&mut h, 1, Col::Name);
        press_with(&mut h, Modifiers::COMMAND, Key::ArrowDown);
        assert_eq!(names(&h)[..3], ["Site setup", "Foundations", "Fence"]);
        assert_eq!(h.state().cell.row, 2);

        select(&mut h, 1, Col::Name);
        press(&mut h, Key::Delete);
        assert_eq!(names(&h)[..2], ["Site setup", "Fence"]);
        assert!(h.state().project.links.iter().all(|l| l.from != TaskId(2) && l.to != TaskId(2)));
        let edited = h.state().project.clone();

        for _ in 0..4 {
            press_with(&mut h, Modifiers::COMMAND, Key::Z);
        }
        assert_eq!(h.state().project, original);
        assert!(h.state().undo.is_empty() && h.state().unsaved);
        for _ in 0..4 {
            press_with(&mut h, Modifiers::COMMAND, Key::Y);
        }
        assert_eq!(h.state().project, edited);
        click(&mut h, "Undo");
        assert_eq!(names(&h).len(), 7);
    }

    #[test]
    fn typing_is_kept_when_something_else_happens() {
        let dir = TempDir::new("list-keep");
        let mut h = example(&dir);
        let path = dir.0.join("house.oplan");
        h.state_mut().path = Some(path.clone());
        select(&mut h, 0, Col::Name);
        type_text(&mut h, "Fence off");
        press_with(&mut h, Modifiers::COMMAND, Key::S);
        assert_eq!(crate::files::load(&path).unwrap().tasks[0].name, "Fence off");

        type_text(&mut h, "Survey");
        click(&mut h, "New task");
        assert_eq!(names(&h)[..2], ["New task", "Survey"]);
        type_text(&mut h, "First");
        click(&mut h, "Project");
        assert_eq!(names(&h)[0], "First");
    }

    #[test]
    fn a_word_typed_in_project_details_is_undone_in_one_go() {
        let dir = TempDir::new("list-details");
        let mut h = example(&dir);
        click(&mut h, "Project");
        h.get_by_label("Name").focus();
        h.run_steps(2);
        type_text(&mut h, " two");
        assert_ne!(h.state().project.name, "Small House");
        assert_eq!(h.state().undo.len(), 1);
        click(&mut h, "Home");
        press_with(&mut h, Modifiers::COMMAND, Key::Z);
        assert_eq!(h.state().project.name, "Small House");
    }

    #[test]
    fn long_lists_scroll_to_the_selected_row() {
        let dir = TempDir::new("list-long");
        let mut h = start(&dir);
        let day = 480;
        h.state_mut()
            .edit(|p| {
                p.tasks = (1..=10_000).map(|i| Task::new(TaskId(i), format!("Job {i}"), day)).collect();
                p.links = (1..10_000)
                    .filter(|i| i % 10 != 0)
                    .map(|i| engine::Link::new(TaskId(i), TaskId(i + 1), LinkKind::FinishToStart))
                    .collect();
            })
            .unwrap();
        h.run_steps(3);
        press(&mut h, Key::End);
        h.get_by_label("Job 10000");
        assert!(h.query_by_label("Job 1").is_none(), "only rows in view are drawn");
        type_text(&mut h, "Last");
        press(&mut h, Key::Enter);
        assert_eq!(h.state().project.tasks.len(), 10_001);

        // Half-typed text survives being scrolled away from.
        press(&mut h, Key::Home);
        type_text(&mut h, "Renamed");
        h.state_mut().scroll = false;
        h.hover_at(egui::pos2(300.0, 300.0));
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -5000.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(60);
        assert!(h.query_by_label("Job 2").is_none(), "it scrolled");
        assert_eq!(h.state().project.tasks[0].name, "Renamed");

        let time = std::time::Instant::now();
        h.state_mut().edit(|p| p.tasks[5].duration = 960).unwrap();
        println!("one edit of 10,000 tasks: {:?}", time.elapsed());
        let time = std::time::Instant::now();
        h.step();
        println!("one frame: {:?}", time.elapsed());
    }

    #[test]
    fn double_click_edits() {
        let dir = TempDir::new("list-double");
        let mut h = example(&dir);
        let pos = h.get_by_label("Frame").rect().center();
        h.hover_at(pos);
        h.step();
        for _ in 0..2 {
            for pressed in [true, false] {
                h.event(Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            h.step();
        }
        h.run_steps(2);
        type_text(&mut h, " up");
        press(&mut h, Key::Enter);
        assert_eq!(names(&h)[2], "Frame up");
    }

    #[test]
    fn a_whole_burst_of_keys_in_one_slow_frame_is_kept_in_order() {
        let dir = TempDir::new("list-burst");
        let mut h = start(&dir);
        h.run_steps(2);
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let text = |t: &str| Event::Text(t.into());
        // Straight into one frame: the harness gives each queued event its own.
        h.input_mut().events.extend([
            text("Di"), text("g"), key(Key::Tab), text("2"), key(Key::Enter),
        ]);
        h.run_steps(12);
        assert_eq!(names(&h), ["Dig"]);
        assert_eq!(h.state().project.tasks[0].duration, 960);

        select(&mut h, 0, Col::Name);
        h.input_mut().events.extend([
            key(Key::Insert), text("A"), key(Key::Enter), key(Key::Enter), text("!"), key(Key::Enter),
            text("B"), key(Key::Enter),
        ]);
        h.run_steps(20);
        assert_eq!(names(&h), ["A", "Dig!", "B"]);
    }

    #[test]
    fn dropped_text_is_always_mentioned() {
        let dir = TempDir::new("list-dropped");
        for button in ["Delete task", "Move down", "New task"] {
            let mut h = example(&dir);
            select(&mut h, 1, Col::Duration);
            type_text(&mut h, "soon");
            click(&mut h, button);
            let notice = h.state().notice.clone().unwrap_or_default();
            assert!(notice.contains("\"soon\" was not used"), "{button}: {notice}");
        }
    }

    // Two halves, so that they run at the same time.
    #[test]
    fn random_keys_never_break_the_project_1() {
        press_random_keys(3);
    }
    #[test]
    fn random_keys_never_break_the_project_2() {
        press_random_keys(4);
    }

    /// Presses over a thousand random keys, checking that everything still adds up.
    fn press_random_keys(seed: u64) {
        let dir = TempDir::new(&format!("list-random-{seed}"));
        let mut random = crate::text::tests::Random(seed);
        let words = [
            "Wall", "2", "0", "1", "3SS+1d", "2, 4", "5FF-2d", "1d 4h", "9w", "2000w", "x", "é", " ",
            "01/02/2027", "31/12/2199", "2FS+3d nonstop",
        ];
        let keys = [
            Key::Enter, Key::Tab, Key::Escape, Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft,
            Key::ArrowRight, Key::Delete, Key::Insert, Key::Home, Key::End, Key::F2, Key::Backspace,
        ];
        for round in 0..3 {
            let mut h = example(&dir);
            let original = h.state().project.clone();
            for _ in 0..400 {
                match random.below(12) {
                    0..5 => h.event(Event::Text(words[random.below(words.len())].into())),
                    5..10 => h.key_press(keys[random.below(keys.len())]),
                    10 => h.key_press_modifiers(
                        Modifiers::COMMAND,
                        [Key::Z, Key::Y, Key::ArrowUp, Key::ArrowDown][random.below(4)],
                    ),
                    _ => h.key_press_modifiers(Modifiers::SHIFT, Key::Tab),
                }
                h.step();
                let app = h.state();
                assert_eq!(app.result, engine::schedule(&app.project));
                assert!(app.result.is_ok(), "round {round}: {:?}", app.result);
                assert_eq!(app.after, crate::text::show_links(&app.project));
                assert!(app.undo.len() <= 50 && app.cell.row <= app.project.tasks.len());
                assert!(app.project.tasks.iter().all(|t| !t.name.trim().is_empty()));
                for (row, text) in app.after.iter().enumerate() {
                    let id = app.project.tasks[row].id;
                    let links = crate::text::read_links(&app.project, row, text).unwrap();
                    let real: Vec<_> =
                        app.project.links.iter().filter(|l| l.to == id).copied().collect();
                    assert_eq!(links, real, "what is shown is what is stored");
                }
            }
            h.state_mut().finish_edit();
            let path = dir.0.join("r.oplan");
            crate::files::save(&path, &h.state().project).unwrap();
            assert_eq!(crate::files::load(&path).unwrap(), h.state().project);
            let (end, full) = (h.state().project.clone(), h.state().undo.len() == 50);
            let mut steps = 0;
            while !h.state().undo.is_empty() {
                h.state_mut().step_back();
                steps += 1;
            }
            assert!(full || h.state().project == original);
            for _ in 0..steps {
                h.state_mut().step_forward();
            }
            assert_eq!(h.state().project, end);
            h.state_mut().unsaved = false;
        }
    }
}
