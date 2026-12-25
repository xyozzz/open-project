//! The task list: a table you type into, like a spreadsheet.

use chrono::NaiveTime;
use eframe::egui::{self, Color32, Event, EventFilter, Key, Modifiers, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use engine::outline::{end_of, move_down, move_in, move_out, move_up};
use engine::{Constraint, Driver, Group, GroupId, Item, Line, Project, TagId, Task, TaskId, Warning};

use crate::app::App;
use crate::money::show_money;
use crate::people::show_resources;
use crate::progress::percent_of;
use crate::views::{is_filtering, set_tag, tag_value};
use crate::text::{
    DATE, Units, explain, link_tasks, read_date, read_duration, read_links, show_duration,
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
    Calendar,
    Deadline,
    Done,
    Started,
    Finished,
    Slip,
    Who,
    Extra,
    Cost,
    Spent,
    Range,
    Notes,
    Tag(TagId),
}

impl Col {
    pub const ALWAYS: [Col; 18] = [
        Col::Name,
        Col::Duration,
        Col::Start,
        Col::Finish,
        Col::After,
        Col::Spare,
        Col::Calendar,
        Col::Deadline,
        Col::Done,
        Col::Started,
        Col::Finished,
        Col::Slip,
        Col::Who,
        Col::Extra,
        Col::Cost,
        Col::Spent,
        Col::Range,
        Col::Notes,
    ];

    /// How saved views remember a column. Never change these.
    pub fn key(self) -> String {
        match self {
            Col::Name => "name",
            Col::Duration => "duration",
            Col::Start => "start",
            Col::Finish => "finish",
            Col::After => "after",
            Col::Spare => "spare",
            Col::Calendar => "calendar",
            Col::Deadline => "deadline",
            Col::Done => "done",
            Col::Started => "started",
            Col::Finished => "finished",
            Col::Slip => "slip",
            Col::Who => "who",
            Col::Extra => "extra cost",
            Col::Cost => "cost",
            Col::Spent => "spent",
            Col::Range => "range",
            Col::Notes => "notes",
            Col::Tag(id) => return format!("tag {}", id.0),
        }
        .into()
    }
    pub fn title(self, project: &Project) -> String {
        match self {
            Col::Tag(id) => {
                let tag = project.tags.iter().find(|t| t.id == id);
                return tag.map(|t| t.name.clone()).unwrap_or_default();
            }
            Col::Name => "Task",
            Col::Duration => "Duration",
            Col::Start => "Start",
            Col::Finish => "Finish",
            Col::After => "Comes after",
            Col::Spare => "Spare time",
            Col::Calendar => "Calendar",
            Col::Deadline => "Deadline",
            Col::Done => "Done",
            Col::Started => "Started",
            Col::Finished => "Finished",
            Col::Slip => "Late by",
            Col::Who => "Who and what",
            Col::Extra => "Extra cost",
            Col::Cost => "Cost",
            Col::Spent => "Spent",
            Col::Range => "Could take",
            Col::Notes => "Notes",
        }
        .into()
    }
    fn help(self) -> &'static str {
        match self {
            Col::Name => "What the task is called",
            Col::Duration => "Working time: 5 or 5d is days, 2w weeks, 4h hours, 30m minutes. 0 is a milestone",
            Col::Start => "Worked out for you. Type a date to stop the task starting before it, or clear it to undo that",
            Col::Finish => "Worked out for you",
            Col::After => "Row numbers this task waits for, like 2, 3.\n3SS starts with task 3, 3FF finishes with it, 3FS+2d waits 2 days after it",
            Col::Spare => "How late the task can run before the whole job is late",
            Col::Calendar => "The calendar this task works to. Type its name, or clear it for the main one. Make calendars in the Project tab",
            Col::Deadline => "Turns the start date red if the task finishes after this. It never moves the task",
            Col::Done => "How much of the task is done, like 50%. 100% finishes it, 0 clears its progress",
            Col::Started => "The day it really started",
            Col::Finished => "The day it was really finished",
            Col::Slip => "How much later it finishes than in the baseline chosen in the Format tab",
            Col::Who => "Who and what it needs, like Joiner x2, Digger, Concrete 30.\nFor people and machines the number is how many work on it, for materials how much it uses",
            Col::Extra => "Money on top of the people, machines and materials, such as a fixed price",
            Col::Cost => "Worked out for you: the extra cost, and the people, machines and materials at their prices in the Allocation tab",
            Col::Spent => "What it has really cost so far. Left empty, it is taken from how much is done",
            Col::Range => "The shortest and longest it could take, like 4d to 8d. Used by the Risk window",
            Col::Notes => "Anything worth remembering. Notes sent from site by phone come here too",
            Col::Tag(_) => "Your own label. Type a value, new or used before. Colours are in the Format tab",
        }
    }
    pub fn width(self) -> f32 {
        match self {
            Col::Name => 170.0,
            Col::Duration => 70.0,
            Col::Start | Col::Finish | Col::Deadline | Col::Started | Col::Finished => 90.0,
            Col::Done => 60.0,
            Col::Slip => 80.0,
            Col::Extra | Col::Cost | Col::Spent => 90.0,
            Col::Who | Col::Notes => 190.0,
            Col::After | Col::Calendar | Col::Range | Col::Tag(_) => 100.0,
            Col::Spare => 80.0,
        }
    }
    fn can_edit(self) -> bool {
        !matches!(self, Col::Finish | Col::Spare | Col::Slip | Col::Cost)
    }
}

/// The selected cell. The row after the last task is blank, for adding one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub row: usize,
    pub col: Col,
}

/// A line of the list that is on show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub item: Item,
    pub depth: usize,
    /// Its place among all the lines, with those that are not on show.
    pub line: usize,
    /// Its place among the tasks, if it is one. Its number is one more than this.
    pub task: Option<usize>,
    /// How much of a group's work is done.
    percent: u8,
    /// The tasks inside a group.
    start: usize,
    end: usize,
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

fn day_text(time: engine::Time) -> String {
    time.format(DATE).to_string()
}

pub fn new_task(project: &Project, name: &str) -> Task {
    // A baseline may remember a deleted task, whose number must not be used again.
    let old = project.baselines.iter().flat_map(|b| b.tasks.iter().map(|t| t.0));
    let last = project.tasks.iter().map(|t| t.id).chain(old).max().map_or(0, |id| id.0);
    let day = Units::of(project, None).day();
    Task::new(TaskId(last.saturating_add(1)), name, day)
}

pub fn constraint_help(constraint: Constraint) -> Option<String> {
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
    pub fn all_columns(&self) -> Vec<Col> {
        Col::ALWAYS.into_iter().chain(self.project.tags.iter().map(|t| Col::Tag(t.id))).collect()
    }
    pub fn columns(&self) -> Vec<Col> {
        if self.tab == "BIM" {
            return vec![Col::Name, Col::Start, Col::Finish];
        }
        if self.tab == "Allocation" && self.money {
            return vec![Col::Name, Col::Extra, Col::Cost, Col::Spent, Col::Done];
        }
        if self.tab == "Allocation" {
            return vec![Col::Name, Col::Who, Col::Duration, Col::Start, Col::Finish];
        }
        let mut columns = self.all_columns();
        columns.retain(|c| *c == Col::Name || !self.settings.hidden.contains(&c.key()));
        columns
    }

    /// Works out which lines are on show.
    pub fn refresh_rows(&mut self) {
        let lines = self.project.lines();
        self.rows.clear();
        let mut shown_at = vec![None; self.project.tasks.len()];
        let (mut tasks, mut skip_to) = (0, 0);
        // A filter shows what it finds even in closed groups.
        let found = is_filtering(&self.settings).then(|| self.filtered(&lines));
        for (i, line) in lines.iter().enumerate() {
            let task = matches!(line.item, Item::Task(_)).then_some(tasks);
            tasks += task.is_some() as usize;
            if i < skip_to || found.as_ref().is_some_and(|f| !f.contains(&i)) {
                continue;
            }
            if let Some(task) = task {
                shown_at[task] = Some(self.rows.len());
            }
            let mut end = tasks;
            let percent = if task.is_none() {
                let inside = &lines[i..end_of(&lines, i)];
                let count = inside.iter().filter(|l| matches!(l.item, Item::Task(_))).count();
                end += count;
                percent_of(self.project.tasks.get(tasks..tasks + count).unwrap_or_default())
            } else {
                0
            };
            self.rows.push(Row { item: line.item, depth: line.depth, line: i, task, percent, start: tasks, end });
            if found.is_none() && matches!(line.item, Item::Group(id) if self.closed.contains(&id)) {
                skip_to = end_of(&lines, i);
            }
        }
        self.link_rows = link_tasks(&self.project)
            .into_iter()
            .map(|link| link.and_then(|(a, b)| Some((shown_at[a]?, shown_at[b]?))))
            .collect();
    }

    /// The place among the tasks of the task on this row.
    pub fn task_on(&self, row: usize) -> Option<usize> {
        self.rows.get(row)?.task
    }
    pub fn group_on(&self, row: usize) -> Option<&Group> {
        let Item::Group(id) = self.rows.get(row)?.item else { return None };
        self.project.groups.iter().find(|g| g.id == id)
    }

    pub fn select(&mut self, row: usize, col: Col) {
        self.cell = Cell { row, col };
        self.anchor = row;
    }
    fn selected(&self) -> std::ops::RangeInclusive<usize> {
        self.cell.row.min(self.anchor)..=self.cell.row.max(self.anchor)
    }
    /// Selects this many rows from the given line on, opening groups to show it.
    pub fn select_line(&mut self, line: usize, count: usize) {
        let lines = self.project.lines();
        let mut depth = lines[line].depth;
        for above in lines[..line].iter().rev() {
            if above.depth < depth {
                depth = above.depth;
                if let Item::Group(id) = above.item {
                    self.closed.remove(&id);
                }
            }
        }
        self.refresh_rows();
        if let Some(row) = self.rows.iter().position(|r| r.line == line) {
            self.cell.row = row;
            self.anchor = (row + count).saturating_sub(1).min(self.rows.len() - 1);
            self.scroll = true;
        }
    }

    pub fn toggle_group(&mut self, id: GroupId) {
        self.finish_edit();
        if !self.closed.remove(&id) {
            self.closed.insert(id);
        }
        let item = self.rows.get(self.cell.row).map(|r| r.item);
        self.refresh_rows();
        // Stay on the same line, or go to the group that now hides it.
        let same = self.rows.iter().position(|r| Some(r.item) == item);
        let row = same.or_else(|| self.rows.iter().position(|r| r.item == Item::Group(id)));
        self.select(row.unwrap_or(0), self.cell.col);
    }

    pub fn cell_text(&self, row: usize, col: Col) -> String {
        if let Some(group) = self.group_on(row) {
            let schedule = self.result.as_ref().ok();
            let dates = schedule.and_then(|s| s.groups.get(&group.id));
            let units = Units::of(&self.project, None);
            let inside = self.rows[row].start..self.rows[row].end;
            let sum = |of: &[f64]| {
                show_money(&self.project, of.get(inside).unwrap_or_default().iter().sum())
            };
            return match (col, dates) {
                (Col::Cost, _) => sum(&self.costs),
                (Col::Spent, _) => sum(&self.spent),
                (Col::Name, _) => group.name.clone(),
                (Col::Duration, Some(d)) => {
                    let work = self.project.calendar(None).map(|c| c.work_between(d.start, d.finish));
                    show_duration(work.unwrap_or(0), units)
                }
                (Col::Start, Some(d)) => d.start.format(DATE).to_string(),
                (Col::Finish, Some(d)) => d.finish.format(DATE).to_string(),
                (Col::Done, _) => format!("{}%", self.rows[row].percent),
                (Col::Spare, Some(d)) => show_duration(d.total_float, units),
                _ => String::new(),
            };
        }
        let Some(place) = self.task_on(row) else { return String::new() };
        let task = &self.project.tasks[place];
        let units = Units::of(&self.project, task.calendar);
        let dates = self.dates_of(row);
        match col {
            Col::Name => task.name.clone(),
            Col::Duration => show_duration(task.duration as i64, units),
            Col::After => self.after[place].clone(),
            Col::Start => dates.map(|d| d.start.format(DATE).to_string()).unwrap_or_default(),
            Col::Finish => dates.map(|d| d.finish.format(DATE).to_string()).unwrap_or_default(),
            Col::Spare => dates.map(|d| show_duration(d.total_float, units)).unwrap_or_default(),
            Col::Done => format!("{}%", task.progress.percent),
            Col::Started => task.progress.started.map(day_text).unwrap_or_default(),
            Col::Finished => task.progress.finished.map(day_text).unwrap_or_default(),
            Col::Slip => self
                .baseline_dates(task.id)
                .zip(dates)
                .zip(self.project.calendar(task.calendar))
                .map(|((was, now), c)| {
                    let slip = c.work_between(was.1, now.finish) - c.work_between(now.finish, was.1);
                    show_duration(slip, units)
                })
                .unwrap_or_default(),
            Col::Calendar => {
                let calendar = task.calendar.and_then(|id| self.project.calendar(Some(id)));
                calendar.map(|c| c.name.clone()).unwrap_or_default()
            }
            Col::Deadline => {
                task.deadline.map(|d| d.format(DATE).to_string()).unwrap_or_default()
            }
            Col::Who => show_resources(&self.project, task),
            Col::Extra if task.cost == 0.0 => String::new(),
            Col::Extra => show_money(&self.project, task.cost),
            Col::Cost => show_money(&self.project, self.costs[place]),
            Col::Range => self.show_range(place),
            Col::Notes => task.notes.replace('\n', " / "),
            Col::Spent => task.spent.map(|n| show_money(&self.project, n)).unwrap_or_default(),
            Col::Tag(tag) => {
                tag_value(&self.project, task, tag).map(|v| v.name.clone()).unwrap_or_default()
            }
        }
    }

    /// Adds a task before the line at `line`, or at the end.
    fn add_task(&mut self, name: &str, line: Option<usize>) -> Result<(), String> {
        let task = new_task(&self.project, name);
        let mut lines = self.project.lines();
        let at = line.unwrap_or(lines.len());
        let depth = match (line, lines.last()) {
            (Some(at), _) => lines[at].depth,
            (None, Some(Line { item: Item::Group(_), depth })) => depth + 1,
            (None, Some(last)) => last.depth,
            (None, None) => 0,
        };
        lines.insert(at, Line { item: Item::Task(task.id), depth });
        self.keep.insert(task.id);
        self.edit(|p| {
            p.tasks.push(task);
            p.set_lines(&lines);
        })?;
        self.select_line(at, 1);
        Ok(())
    }

    fn set_cell(&mut self, row: usize, col: Col, text: &str) -> Result<(), String> {
        let text = text.trim();
        if let Some(id) = self.group_on(row).map(|g| g.id) {
            if text.is_empty() {
                return Err("A group needs a name".into());
            }
            return self.edit(|p| {
                for g in p.groups.iter_mut().filter(|g| g.id == id) {
                    g.name = text.into();
                }
            });
        }
        let Some(place) = self.task_on(row) else {
            return if text.is_empty() { Ok(()) } else { self.add_task(text, None) };
        };
        let task = &self.project.tasks[place];
        self.keep.insert(task.id);
        match col {
            Col::Name if text.is_empty() => Err("A task needs a name".into()),
            Col::Name => self.edit(|p| p.tasks[place].name = text.into()),
            Col::Duration => {
                let duration = read_duration(text, Units::of(&self.project, task.calendar))
                    .ok_or("Type a length like 5d, 2w, 4h or 1d 4h")?;
                self.edit(|p| p.tasks[place].duration = duration)
            }
            Col::Start if text.is_empty() => {
                self.edit(|p| p.tasks[place].constraint = Constraint::Asap)
            }
            Col::Start => {
                let date = read_date(text).ok_or("Use day/month/year, like 25/12/2026")?;
                self.set_start(row, date)
            }
            Col::After => {
                let (id, links) = (task.id, read_links(&self.project, place, text)?);
                self.edit(|p| {
                    p.links.retain(|l| l.to != id);
                    p.links.extend(links);
                })
            }
            Col::Calendar => {
                let calendars = &self.project.calendars;
                let same = |name: &str| name.to_lowercase() == text.to_lowercase();
                let calendar = match calendars.iter().find(|(_, c)| same(&c.name)) {
                    _ if text.is_empty() => None,
                    Some((id, _)) => Some(*id),
                    None => {
                        let names: Vec<&str> = calendars.iter().map(|(_, c)| c.name.as_str()).collect();
                        return Err(format!("Type one of: {}", names.join(", ")));
                    }
                };
                self.edit(|p| p.tasks[place].calendar = calendar)
            }
            Col::Deadline => {
                let date = read_date(text);
                if date.is_none() && !text.is_empty() {
                    return Err("Use day/month/year, like 25/12/2026".into());
                }
                let end = date.and_then(|d| d.and_hms_opt(23, 59, 0));
                self.edit(|p| p.tasks[place].deadline = end)
            }
            Col::Tag(tag) => self.edit(|p| set_tag(p, place, tag, text)),
            Col::Who => self.type_resources(place, text),
            Col::Done => {
                let percent = text.trim_end_matches('%').trim();
                let percent = if percent.is_empty() { Some(0) } else { percent.parse().ok() };
                let percent = percent.filter(|p: &u8| *p <= 100).ok_or("Type a number from 0 to 100")?;
                self.set_done(row, percent)
            }
            Col::Started | Col::Finished => {
                let date = read_date(text);
                if date.is_none() && !text.is_empty() {
                    return Err("Use day/month/year, like 25/12/2026".into());
                }
                self.set_actual(row, col == Col::Finished, date)
            }
            Col::Extra => self.type_cost(place, text),
            Col::Spent => self.type_spent(place, text),
            Col::Range => self.type_range(place, text),
            Col::Notes => self.edit(|p| p.tasks[place].notes = text.replace(" / ", "\n")),
            Col::Finish | Col::Spare | Col::Slip | Col::Cost => Ok(()),
        }
    }

    pub fn set_start(&mut self, row: usize, date: chrono::NaiveDate) -> Result<(), String> {
        let Some(place) = self.task_on(row) else { return Ok(()) };
        let constraint = match self.project.tasks[place].constraint {
            Constraint::MustStart(t) => Constraint::MustStart(date.and_time(t.time())),
            // Midnight, so that it works whatever time the calendar's day starts.
            _ => Constraint::StartNoEarlier(date.and_time(NaiveTime::MIN)),
        };
        self.edit(|p| p.tasks[place].constraint = constraint)?;
        self.notice = self.why_not_on(row, date);
        Ok(())
    }

    /// Explains a start date that is not the one asked for.
    fn why_not_on(&self, row: usize, asked: chrono::NaiveDate) -> Option<String> {
        let task = &self.project.tasks[self.task_on(row)?];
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
        if self.cell.row >= self.rows.len() {
            self.cell = Cell { row: self.rows.len(), col: Col::Name };
        }
        self.anchor = self.cell.row;
        let group = self.group_on(self.cell.row).is_some();
        if !self.cell.col.can_edit() || group && self.cell.col != Col::Name {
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
        self.cell.col = Col::Name;
        let line = self.rows.get(self.cell.row).map(|r| r.line);
        if line.is_some()
            && let Err(e) = self.add_task("New task", line)
        {
            self.notice = Some(e);
            return;
        }
        self.begin_naming("New task");
    }

    /// Opens an empty box. Left empty, nothing changes and the line keeps the name it has.
    fn begin_naming(&mut self, hint: &'static str) {
        self.begin_edit(None);
        if let Some(edit) = &mut self.editing {
            edit.text.clear();
            edit.original.clear();
            edit.hint = hint;
        }
    }

    /// The selected lines with everything inside them.
    fn selected_lines(&self, lines: &[Line]) -> Option<(usize, usize)> {
        let rows = self.selected();
        let first = self.rows.get(*rows.start())?.line;
        let last = self.rows.get((*rows.end()).min(self.rows.len().checked_sub(1)?))?.line;
        Some((first, end_of(lines, last)))
    }

    /// While a filter hides some lines, moving the others would do surprising things.
    fn refuse_if_filtering(&mut self) -> bool {
        let on = is_filtering(&self.settings);
        if on {
            self.notice = Some("Press Show everything in the View tab first".into());
        }
        on
    }

    pub fn delete_task(&mut self) {
        self.finish_edit();
        let mut lines = self.project.lines();
        let Some((from, to)) = self.selected_lines(&lines) else { return };
        let row = *self.selected().start();
        if is_filtering(&self.settings) {
            let rows = || self.selected().filter_map(|r| self.rows.get(r));
            if rows().any(|r| r.task.is_none()) {
                self.refuse_if_filtering(); // the group may hold tasks that are not on show
                return;
            }
            let gone: Vec<Item> = rows().map(|r| r.item).collect();
            lines.retain(|l| !gone.contains(&l.item));
        } else {
            lines.drain(from..to);
        }
        self.try_edit(|p| p.set_lines(&lines));
        self.select(row, self.cell.col);
    }

    /// Moves the selected lines with one of the engine's moves.
    fn move_lines(&mut self, act: fn(&mut Vec<Line>, usize, usize) -> Option<usize>, no: &str) {
        self.finish_edit();
        if self.refuse_if_filtering() {
            return;
        }
        let mut lines = self.project.lines();
        let Some((from, to)) = self.selected_lines(&lines) else { return };
        if lines[from..to].iter().any(|l| l.depth < lines[from].depth) {
            self.notice = Some("Select lines from the same group to move them together".into());
            return;
        }
        let count = self.selected().count();
        match act(&mut lines, from, to) {
            Some(at) => {
                self.try_edit(|p| p.set_lines(&lines));
                self.select_line(at, count);
            }
            None if !no.is_empty() => self.notice = Some(no.into()),
            None => {}
        }
    }

    pub fn move_task(&mut self, down: bool) {
        self.move_lines(if down { move_down } else { move_up }, "");
    }
    fn move_into_group(&mut self) {
        self.move_lines(move_in, "There is no group just above to move into");
    }
    fn move_out_of_group(&mut self) {
        self.move_lines(move_out, "This is not in a group");
    }

    /// Puts the selected lines in a new group, or adds an empty one at the end.
    pub fn new_group(&mut self) {
        self.finish_edit();
        if self.refuse_if_filtering() {
            return;
        }
        let id = GroupId(self.project.groups.iter().map(|g| g.id.0).max().unwrap_or(0) + 1);
        let mut lines = self.project.lines();
        let block = self.selected_lines(&lines).filter(|_| self.cell.row < self.rows.len());
        let (from, to) = block.unwrap_or((lines.len(), lines.len()));
        let depth = lines.get(from).map_or(0, |l| l.depth);
        if lines[from..to].iter().any(|l| l.depth < depth) {
            self.notice = Some("Select lines from the same group to put them in a new one".into());
            return;
        }
        for line in &mut lines[from..to] {
            line.depth += 1;
        }
        lines.insert(from, Line { item: Item::Group(id), depth });
        self.try_edit(|p| {
            p.groups.push(Group { id, name: "New group".into(), parent: None });
            p.set_lines(&lines);
        });
        self.select_line(from, 1);
        self.cell.col = Col::Name;
        self.begin_naming("New group");
    }

    pub fn list_buttons(&mut self, ui: &mut egui::Ui) {
        let (row, count) = (self.cell.row, self.rows.len());
        let button = |ui: &mut egui::Ui, on: bool, text: &str, help: &str| {
            ui.add_enabled(on, egui::Button::new(text)).on_hover_text(help).clicked()
        };
        if button(ui, true, "New task", "Adds a task above the selected one (Insert)") {
            self.insert_task();
        }
        if button(ui, true, "New group", "Puts the selected lines in a new group (Ctrl+G)") {
            self.new_group();
        }
        if button(ui, row < count, "Delete", "Deletes the selected lines (Delete)") {
            self.delete_task();
        }
        if button(ui, row < count, "Move up", "Ctrl+Up") {
            self.move_task(false);
        }
        if button(ui, row < count, "Move down", "Ctrl+Down") {
            self.move_task(true);
        }
        if button(ui, row < count, "Move in", "Into the group above (Ctrl+Right)") {
            self.move_into_group();
        }
        if button(ui, row < count, "Move out", "Out of its group (Ctrl+Left)") {
            self.move_out_of_group();
        }
        ui.separator();
        if button(ui, !self.undo.is_empty(), "Undo", "Ctrl+Z") {
            self.step_back();
        }
        if button(ui, !self.redo.is_empty(), "Redo", "Ctrl+Y") {
            self.step_forward();
        }
        ui.separator();
        if button(ui, true, "Find mistakes", "Looks for tasks that are not linked, dates that cannot work and more") {
            self.mistakes_open = !self.mistakes_open;
        }
        if button(ui, true, "Risk", "How likely the finish date is, if tasks take less or more time") {
            self.risk_open = !self.risk_open;
        }
    }

    fn go(&mut self, rows: isize, cols: isize) {
        let columns = self.columns();
        let col = columns.iter().position(|c| *c == self.cell.col).unwrap_or(0);
        let col = col.saturating_add_signed(cols).min(columns.len() - 1);
        let row = self.cell.row.saturating_add_signed(rows).min(self.rows.len());
        self.select(row, columns[col]);
        self.scroll = true;
    }

    /// Tab goes through the cells that can be typed in, then on to the next row.
    fn tab(&mut self, back: bool) {
        let last = *self.columns().last().expect("Name is always there");
        loop {
            let before = self.cell;
            self.go(0, if back { -1 } else { 1 });
            if self.cell == before {
                let row = if back { before.row.wrapping_sub(1) } else { before.row + 1 };
                if row > self.rows.len() {
                    return;
                }
                self.select(row, if back { last } else { Col::Name });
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
            if count(Modifiers::COMMAND, Key::G) > 0 {
                return self.new_group();
            }
            for _ in 0..count(Modifiers::COMMAND, Key::ArrowRight) {
                self.move_into_group();
            }
            for _ in 0..count(Modifiers::COMMAND, Key::ArrowLeft) {
                self.move_out_of_group();
            }
            let page = 15;
            for (modifiers, key, down) in
                [(Modifiers::COMMAND, Key::ArrowUp, false), (Modifiers::COMMAND, Key::ArrowDown, true)]
            {
                for _ in 0..count(modifiers, key) {
                    self.move_task(down);
                }
            }
            // Shift keeps the other end of the selection where it is.
            let more = count(Modifiers::SHIFT, Key::ArrowDown) - count(Modifiers::SHIFT, Key::ArrowUp);
            if more != 0 {
                let anchor = self.anchor;
                self.go(more, 0);
                self.cell.row = self.cell.row.min(self.rows.len().saturating_sub(1));
                self.anchor = anchor.min(self.rows.len().saturating_sub(1));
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
        self.cell.row = self.cell.row.min(self.rows.len());
        self.anchor = self.anchor.min(self.rows.len());
        if !self.columns().contains(&self.cell.col) {
            self.finish_edit(); // the column is not on show any more
            self.cell.col = Col::Name;
        }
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
        let columns = self.columns();
        let columns_key: Vec<String> = columns.iter().map(|c| c.key()).collect();
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .cell_margin(egui::Margin::symmetric(4, 0))
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .resizable(true)
            .auto_shrink([true, false])
            .animate_scrolling(false)
            .id_salt(&columns_key)
            .column(Column::exact(44.0));
        for col in &columns {
            table = table.column(Column::initial(col.width()).at_least(50.0).clip(true));
        }
        if std::mem::take(&mut self.scroll) {
            table = table.scroll_to_row(self.cell.row, None);
        } else if let Some(offset) = self.view.scroll_to.take() {
            table = table.vertical_scroll_offset(offset);
        }
        let was_shown = self.editing.as_ref().is_some_and(|e| e.shown);
        let mut still_shown = false;
        let mut clicked = None;
        let mut toggled = None;
        let output = table
            .header(HEADER, |mut header| {
                header.col(|_| {});
                for &col in &columns {
                    header.col(|ui| {
                        ui.strong(col.title(&self.project)).on_hover_text(col.help());
                    });
                }
            })
            .body(|body| {
                body.rows(ROW, self.rows.len() + 1, |mut row| {
                    let r = row.index();
                    row.set_selected(self.selected().contains(&r));
                    row.col(|ui| {
                        let response = ui.interact(ui.max_rect(), ui.scope_id().with("cell"), Sense::click());
                        if let Some(place) = self.task_on(r) {
                            ui.weak((place + 1).to_string());
                        }
                        if response.clicked() {
                            clicked = Some((Cell { row: r, col: Col::Name }, false));
                        }
                    });
                    for &col in &columns {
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
                            if col == Col::Name && self.draw_name_start(ui, r) {
                                toggled = Some(r);
                            }
                            self.draw_cell(ui, cell, response);
                        });
                    }
                });
            });
        if was_shown && !still_shown {
            self.finish_edit(); // scrolled out of sight
        }
        if let Some(id) = toggled.and_then(|r| self.group_on(r)).map(|g| g.id) {
            self.toggle_group(id);
            grid.request_focus();
        } else if let Some((cell, double)) = clicked {
            self.finish_edit();
            let anchor = self.anchor;
            self.select(cell.row, cell.col);
            if ui.input(|i| i.modifiers.shift) {
                self.anchor = anchor;
            }
            grid.request_focus();
            if double {
                self.begin_edit(None);
            }
        }
        (output.inner_rect, output.state.unclamped_offset().y)
    }

    /// Indents a name, with a triangle to open and close a group. True if it was clicked.
    fn draw_name_start(&self, ui: &mut egui::Ui, row: usize) -> bool {
        let Some(line) = self.rows.get(row) else { return false };
        ui.add_space(line.depth as f32 * 14.0);
        let Item::Group(id) = line.item else { return false };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(14.0, ROW), Sense::click());
        let closed = self.closed.contains(&id);
        response.widget_info(|| {
            let text = if closed { "Open group" } else { "Close group" };
            egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, text)
        });
        let c = rect.center();
        let corners = if closed {
            [egui::vec2(-3.0, -4.5), egui::vec2(4.0, 0.0), egui::vec2(-3.0, 4.5)]
        } else {
            [egui::vec2(-4.5, -3.0), egui::vec2(4.5, -3.0), egui::vec2(0.0, 4.0)]
        };
        let corners = corners.map(|v| c + v).to_vec();
        let colour = ui.visuals().text_color();
        ui.painter().add(egui::Shape::convex_polygon(corners, colour, egui::Stroke::NONE));
        response.clicked()
    }

    fn draw_cell(&self, ui: &mut egui::Ui, cell: Cell, response: egui::Response) {
        if cell == self.cell {
            let stroke = ui.visuals().selection.stroke;
            ui.painter().rect_stroke(ui.max_rect(), 0.0, stroke, egui::StrokeKind::Inside);
        }
        if self.group_on(cell.row).is_some() {
            let text = RichText::new(self.cell_text(cell.row, cell.col)).strong();
            ui.add(egui::Label::new(text).truncate().selectable(false));
            return;
        }
        let Some(task) = self.task_on(cell.row).map(|place| &self.project.tasks[place]) else {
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
        h.state_mut().select(row, col);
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
        for button in ["Delete", "Move down", "New task"] {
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
        let mut random = crate::text::tests::Random(seed);
        let words = [
            "Wall", "2", "0", "1", "3SS+1d", "2, 4", "5FF-2d", "1d 4h", "9w", "2000w", "x", "é", " ",
            "01/02/2027", "31/12/2199", "2FS+3d nonstop", "Joiner x2", "£1,200.50", "50", "1d to 3d",
        ];
        let keys = [
            Key::Enter, Key::Tab, Key::Escape, Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft,
            Key::ArrowRight, Key::Delete, Key::Insert, Key::Home, Key::End, Key::F2, Key::Backspace,
        ];
        for round in 0..3 {
            // Its own folder, as the app would offer to bring back the last round's work.
            let dir = TempDir::new(&format!("list-random-{seed}-{round}"));
            let mut h = example(&dir);
            match round {
                1 => h.state_mut().settings.hidden.clear(), // every column
                2 => h.state_mut().tab = "Allocation",
                _ => {}
            }
            let original = h.state().project.clone();
            for _ in 0..400 {
                match random.below(12) {
                    0..5 => h.event(Event::Text(words[random.below(words.len())].into())),
                    5..10 => h.key_press(keys[random.below(keys.len())]),
                    10 => h.key_press_modifiers(
                        Modifiers::COMMAND,
                        [
                            Key::Z, Key::Y, Key::ArrowUp, Key::ArrowDown, Key::G, Key::ArrowRight,
                            Key::ArrowLeft,
                        ][random.below(7)],
                    ),
                    _ => h.key_press_modifiers(
                        Modifiers::SHIFT,
                        [Key::Tab, Key::ArrowUp, Key::ArrowDown][random.below(3)],
                    ),
                }
                h.step();
                let app = h.state();
                assert_eq!(app.result, engine::schedule(&app.project));
                assert!(app.result.is_ok(), "round {round}: {:?}", app.result);
                assert_eq!(app.after, crate::text::show_links(&app.project));
                let mut tidied = app.project.clone();
                tidied.tidy();
                assert_eq!(tidied, app.project);
                assert!(app.undo.len() <= 50 && app.cell.row <= app.rows.len());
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

    fn outline(h: &Harness<App>) -> String {
        let app = h.state();
        let name = |r: &Row, i| "  ".repeat(r.depth) + &app.cell_text(i, Col::Name);
        app.rows.iter().enumerate().map(|(i, r)| name(r, i)).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn grouping_with_the_keyboard() {
        let dir = TempDir::new("list-groups");
        let mut h = example(&dir);
        select(&mut h, 1, Col::Name);
        press_with(&mut h, Modifiers::SHIFT, Key::ArrowDown);
        press_with(&mut h, Modifiers::SHIFT, Key::ArrowDown);
        press_with(&mut h, Modifiers::COMMAND, Key::G);
        type_text(&mut h, "Building");
        press(&mut h, Key::Enter);
        assert_eq!(
            outline(&h),
            "Site setup\nBuilding\n  Foundations\n  Frame\n  Roof\nGarden\nHandover"
        );
        // Its dates cover what is inside, and numbers still count only tasks.
        let app = h.state();
        assert_eq!(app.cell_text(1, Col::Start), app.cell_text(2, Col::Start));
        assert_eq!(app.cell_text(1, Col::Finish), app.cell_text(4, Col::Finish));
        assert_eq!(app.cell_text(1, Col::Duration), "12d");
        assert_eq!(app.cell_text(3, Col::After), "2");
        assert_eq!(app.cell_text(6, Col::After), "4, 5");

        // Garden goes in, then everything moves as one.
        select(&mut h, 5, Col::Name);
        press_with(&mut h, Modifiers::COMMAND, Key::ArrowRight);
        select(&mut h, 1, Col::Name);
        press_with(&mut h, Modifiers::COMMAND, Key::ArrowUp);
        assert_eq!(
            outline(&h),
            "Building\n  Foundations\n  Frame\n  Roof\n  Garden\nSite setup\nHandover"
        );
        select(&mut h, 2, Col::Name);
        press_with(&mut h, Modifiers::COMMAND, Key::ArrowLeft);
        assert_eq!(outline(&h).lines().nth(4), Some("Frame"));
        assert_eq!(h.state().cell.row, 4);
        press_with(&mut h, Modifiers::COMMAND, Key::ArrowLeft);
        assert!(h.state().notice.as_ref().unwrap().contains("not in a group"));

        // Only the name of a group can be typed.
        let before = h.state().project.clone();
        select(&mut h, 0, Col::Duration);
        type_text(&mut h, "9");
        assert!(h.state().editing.is_none());
        assert_eq!(h.state().project, before);

        select(&mut h, 0, Col::Name);
        press(&mut h, Key::Delete);
        assert_eq!(outline(&h), "Frame\nSite setup\nHandover");
        press_with(&mut h, Modifiers::COMMAND, Key::Z);
        assert_eq!(h.state().project, before);
    }

    #[test]
    fn closed_groups_hide_what_is_inside_and_open_when_needed() {
        let dir = TempDir::new("list-closed");
        let mut h = example(&dir);
        h.state_mut().select(4, Col::Name);
        h.state_mut().anchor = 5;
        h.state_mut().new_group();
        h.state_mut().finish_edit();
        h.run_steps(2);
        assert_eq!(h.state().rows.len(), 7);
        select(&mut h, 6, Col::Name);
        click(&mut h, "Close group");
        assert_eq!(outline(&h).lines().last(), Some("New group"));
        assert_eq!(h.state().cell.row, 4, "goes to the group that hid it");
        assert!(h.state().link_rows.iter().any(|l| l.is_none()), "links to hidden tasks are off");

        // Typing at the end adds to the group, so it opens to show the new task.
        press(&mut h, Key::ArrowDown);
        type_text(&mut h, "Snagging");
        press(&mut h, Key::Enter);
        assert_eq!(outline(&h).lines().last(), Some("  Snagging"));
        assert_eq!(h.state().cell.row, 8, "ready for the next one");

        click(&mut h, "Close group");
        select(&mut h, 4, Col::Name);
        press_with(&mut h, Modifiers::COMMAND, Key::ArrowUp);
        assert_eq!(outline(&h).lines().nth(3), Some("New group"), "moves with its contents");
        press(&mut h, Key::Delete);
        assert_eq!(names(&h), ["Site setup", "Foundations", "Frame", "Roof"]);
    }
}
