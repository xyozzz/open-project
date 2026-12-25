//! The bar chart: one bar per task beside its row in the list, against a calendar.

use chrono::{Datelike, Days, Local, Months, NaiveDate, NaiveDateTime, NaiveTime};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};
use engine::{Constraint, Link, LinkKind, Split, TaskId, Time};

use crate::app::App;
use crate::list::{Col, HEADER, ROW};

pub const NORMAL: Color32 = Color32::from_rgb(70, 130, 200);
const CRITICAL: Color32 = Color32::from_rgb(210, 70, 60);
const LINK: Color32 = Color32::from_gray(120);
/// Half the height of a bar.
const HALF: f32 = 6.0;
const SCALES: std::ops::RangeInclusive<f32> = 0.1..=300.0;

/// Which part of time the chart shows.
pub struct View {
    /// Days since 1970 at the left edge.
    left: f64,
    /// Pixels per day.
    scale: f32,
    /// Show the whole job on the next frame.
    pub fit: bool,
    /// Rows scrolled by, asked for by the chart and done by the list.
    pub scroll_to: Option<f32>,
    /// Where things were drawn on the last frame.
    pub canvas: Option<Canvas>,
    pub drag: Option<Drag>,
    /// The row and date of the last right click.
    menu: Option<(usize, NaiveDate)>,
}

/// What the mouse is doing while its button is held on the chart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drag {
    Pan,
    /// Piece 0 moves the whole task, a later one changes the pause before it.
    Move { row: usize, piece: usize, grabbed: f32 },
    /// Pulls the end of the last piece.
    Resize { row: usize },
    Link { row: usize, from_finish: bool },
}

impl Default for View {
    fn default() -> Self {
        View { left: 0.0, scale: 20.0, fit: true, scroll_to: None, canvas: None, drag: None, menu: None }
    }
}

/// Turns dates and rows into places on the screen, and back.
#[derive(Clone, Copy, Debug)]
pub struct Canvas {
    /// The part with bars, below the dates.
    pub body: Rect,
    /// Where the top of row 0 is, which may be scrolled out of sight.
    pub top: f32,
    pub left: f64,
    pub scale: f32,
}

fn days(time: Time) -> f64 {
    time.and_utc().timestamp() as f64 / 86400.0
}

impl Canvas {
    pub fn x(&self, time: Time) -> f32 {
        self.body.left() + ((days(time) - self.left) * self.scale as f64) as f32
    }
    pub fn day_x(&self, date: NaiveDate) -> f32 {
        self.x(date.and_time(NaiveTime::MIN))
    }
    pub fn time(&self, x: f32) -> Time {
        let days = self.left + (x - self.body.left()) as f64 / self.scale as f64;
        chrono::DateTime::from_timestamp((days * 86400.0) as i64, 0).unwrap_or_default().naive_utc()
    }
    /// The nearest midnight.
    fn midnight(&self, x: f32) -> NaiveDate {
        (self.time(x) + chrono::TimeDelta::hours(12)).date()
    }
    /// The middle of a row.
    fn y(&self, row: usize) -> f32 {
        self.top + (row as f32 + 0.5) * ROW
    }
    fn row(&self, y: f32) -> Option<usize> {
        (y >= self.top).then(|| ((y - self.top) / ROW) as usize)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Unit {
    Day,
    Week,
    Month,
    Year,
}

impl Unit {
    fn start(self, date: NaiveDate) -> NaiveDate {
        match self {
            Unit::Day => date,
            Unit::Week => date.week(chrono::Weekday::Mon).first_day(),
            Unit::Month => date.with_day(1).unwrap_or(date),
            Unit::Year => NaiveDate::from_ymd_opt(date.year(), 1, 1).unwrap_or(date),
        }
    }
    fn next(self, date: NaiveDate) -> Option<NaiveDate> {
        match self {
            Unit::Day => date.succ_opt(),
            Unit::Week => date.checked_add_days(Days::new(7)),
            Unit::Month => date.checked_add_months(Months::new(1)),
            Unit::Year => date.checked_add_months(Months::new(12)),
        }
    }
    /// Every start of this unit needed to cover these dates.
    fn cover(self, from: NaiveDate, to: NaiveDate) -> impl Iterator<Item = NaiveDate> {
        std::iter::successors(Some(self.start(from)), move |d| self.next(*d))
            .take_while(move |d| *d <= to)
    }
}

/// The two rows of dates at the top, each with how it is written.
fn scales(pixels_per_day: f32) -> [(Unit, &'static str); 2] {
    match pixels_per_day {
        34.0.. => [(Unit::Month, "%B %Y"), (Unit::Day, "%a %-d")],
        18.0.. => [(Unit::Month, "%B %Y"), (Unit::Day, "%-d")],
        3.0.. => [(Unit::Month, "%b %Y"), (Unit::Week, "%-d")],
        1.0.. => [(Unit::Year, "%Y"), (Unit::Month, "%b")],
        _ => [(Unit::Year, ""), (Unit::Year, "%Y")],
    }
}

/// The corners of a link's line. `out` and `into` are 1 for a bar's finish, -1 for its start.
fn link_line(from: Pos2, out: f32, to: Pos2, into: f32) -> Vec<Pos2> {
    let a = from.x + out * 6.0;
    let b = to.x + into * 10.0;
    let mut line = vec![from];
    if out > 0.0 && into < 0.0 && b < a && to.x >= from.x - 0.5 {
        // No room to go round, so drop onto the bar from above or below.
        let x = to.x.max(from.x) + 3.0;
        let edge = to.y - (to.y - from.y).signum() * HALF;
        return vec![from, pos2(x, from.y), pos2(x, edge)];
    }
    if out == into {
        let x = if out > 0.0 { a.max(b) } else { a.min(b) };
        line.extend([pos2(x, from.y), pos2(x, to.y)]);
    } else if (b - a) * out >= 0.0 {
        line.extend([pos2(a, from.y), pos2(a, to.y)]);
    } else {
        // Go between two rows, as the direct way would cross the bars themselves.
        let y = to.y - (to.y - from.y).signum() * ROW / 2.0;
        line.extend([pos2(a, from.y), pos2(a, y), pos2(b, y), pos2(b, to.y)]);
    }
    line.push(to);
    line
}

fn task_is_split(task: &engine::Task) -> bool {
    task.splits_in_use().next().is_some()
}

/// The dot beside a bar that links are drawn from.
fn handle(bar: Rect, finish: bool) -> Pos2 {
    if finish { bar.right_center() + vec2(9.0, 0.0) } else { bar.left_center() - vec2(9.0, 0.0) }
}

impl App {
    pub fn chart_buttons(&mut self, ui: &mut egui::Ui) {
        if ui.button("Zoom in").clicked() {
            self.zoom(1.5, None);
        }
        if ui.button("Zoom out").clicked() {
            self.zoom(1.0 / 1.5, None);
        }
        if ui.button("Fit whole job").clicked() {
            self.view.fit = true;
        }
        if ui.button("Go to today").clicked() {
            self.centre_on(Local::now().naive_local());
        }
        if ui.button("Go to selected task").clicked()
            && let Some(start) = self.dates_of(self.cell.row).map(|d| d.start)
        {
            self.centre_on(start);
        }
        ui.separator();
        ui.weak("Drag the chart to move it. Ctrl+wheel zooms, Shift+wheel goes sideways. Right-click a bar for more");
    }

    fn task_at(&self, row: usize) -> Option<&engine::Task> {
        self.project.tasks.get(self.task_on(row)?)
    }

    pub fn dates_of(&self, row: usize) -> Option<&engine::TaskDates> {
        self.result.as_ref().ok()?.tasks.get(&self.task_at(row)?.id)
    }

    fn centre_on(&mut self, time: NaiveDateTime) {
        if let Some(canvas) = self.view.canvas {
            self.view.left = days(time) - (canvas.body.width() / 2.0 / canvas.scale) as f64;
        }
    }

    /// Moves the chart only if this time is out of sight.
    pub fn show_time(&mut self, time: NaiveDateTime) {
        let hidden = |c: Canvas| !c.body.x_range().shrink(20.0).contains(c.x(time));
        if self.view.canvas.is_some_and(hidden) {
            self.centre_on(time);
        }
    }

    /// Zooms while keeping the date at `x` where it is.
    fn zoom(&mut self, by: f32, x: Option<f32>) {
        let Some(canvas) = self.view.canvas else { return };
        let from_left = x.map_or(canvas.body.width() / 2.0, |x| x - canvas.body.left()) as f64;
        let fixed = self.view.left + from_left / self.view.scale as f64;
        self.view.scale = (self.view.scale * by).clamp(*SCALES.start(), *SCALES.end());
        self.view.left = fixed - from_left / self.view.scale as f64;
    }

    fn fit(&mut self, width: f32) {
        (self.view.left, self.view.scale) = self.whole_job(width);
    }

    /// The left edge and scale that show the whole job in this width.
    pub fn whole_job(&self, width: f32) -> (f64, f32) {
        let start = self.project.start;
        let mut range = (start, start + chrono::TimeDelta::days(14));
        if let Ok(schedule) = &self.result
            && !self.project.tasks.is_empty()
        {
            let first = schedule.tasks.values().map(|t| t.start).min().unwrap_or(start);
            let last = schedule.tasks.values().map(|t| t.finish).max().unwrap_or(start);
            range = (first, last.max(first + chrono::TimeDelta::days(1)));
        }
        // Room for the name of the task that finishes last.
        let ends = |t: &&engine::Task| self.result.as_ref().ok().and_then(|s| s.tasks.get(&t.id)).map(|d| d.finish);
        let last = self.project.tasks.iter().max_by_key(ends).map_or(0, |t| t.name.chars().count());
        let (before, after) = (16.0, (30.0 + 7.0 * last as f32).clamp(110.0, 260.0).min(width * 0.4));
        let room = (width - before - after).max(50.0);
        let length = (days(range.1) - days(range.0)) as f32;
        let scale = (room / length).clamp(*SCALES.start(), 60.0);
        (days(range.0) - (before / scale) as f64, scale)
    }

    /// `rows` is where the list drew its rows, and `scrolled` how far down it is.
    pub fn chart(&mut self, ui: &mut egui::Ui, rows: Rect, scrolled: f32) {
        let area = ui.max_rect();
        let body = Rect::from_x_y_ranges(area.x_range(), rows.top()..=area.bottom());
        if std::mem::take(&mut self.view.fit) {
            self.fit(area.width());
        }
        let response = ui.interact(area, ui.scope_id().with("chart"), Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::accesskit::Role::Canvas, true, "Bar chart")
        });

        if response.contains_pointer() && ui.is_enabled() {
            let (zoom, wheel, x) = ui.input(|i| {
                (i.zoom_delta(), i.smooth_scroll_delta(), i.pointer.hover_pos().map(|p| p.x))
            });
            if zoom != 1.0 {
                self.zoom(zoom, x);
            } else {
                self.pan(wheel, scrolled, rows.height());
            }
        }
        if response.drag_started()
            && let (Some(canvas), Some(origin)) =
                (self.view.canvas, ui.input(|i| i.pointer.press_origin()))
        {
            self.finish_edit();
            self.view.drag = Some(self.what_is_at(&canvas, origin).unwrap_or(Drag::Pan));
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.view.drag = None;
        }
        if response.dragged() && self.view.drag == Some(Drag::Pan) {
            self.pan(response.drag_delta(), scrolled, rows.height());
        }

        let canvas =
            Canvas { body, top: rows.top() - scrolled, left: self.view.left, scale: self.view.scale };
        self.view.canvas = Some(canvas);
        self.draw_chart(ui, &canvas);

        if let Some(drag) = self.view.drag {
            if let Some(pos) = response.interact_pointer_pos() {
                self.draw_drag(ui, &canvas, drag, pos);
                if response.drag_stopped() {
                    self.view.drag = None;
                    self.drop_at(&canvas, drag, pos);
                    self.focus_list(ui.ctx());
                }
            } else {
                self.view.drag = None;
            }
        } else if let Some(pos) = response.hover_pos() {
            self.draw_handles(ui, &canvas, pos);
        }

        let count = self.rows.len();
        let row_at = |p: Pos2| canvas.row(p.y).filter(|r| body.contains(p) && *r < count);
        let hovered = response.hover_pos().filter(|_| !response.dragged());
        if let Some(row) = hovered.and_then(|p| self.bar_at(&canvas, p)) {
            let name = match (self.task_at(row), self.group_on(row)) {
                (Some(t), _) => &t.name,
                (_, Some(g)) => &g.name,
                _ => "",
            };
            if let Some((start, finish)) = self.span(row) {
                let text = format!(
                    "{name}\n{} to {}",
                    start.format("%a %d/%m/%Y %H:%M"),
                    finish.format("%a %d/%m/%Y %H:%M"),
                );
                response.clone().on_hover_text_at_pointer(text);
            }
        }
        if response.clicked()
            && let Some(row) = response.interact_pointer_pos().and_then(row_at)
        {
            self.finish_edit();
            self.select(row, Col::Name);
            self.focus_list(ui.ctx());
        }
        if response.secondary_clicked() {
            let at = response.interact_pointer_pos();
            self.view.menu = at.and_then(|p| Some((row_at(p)?, canvas.midnight(p.x))));
            if let Some((row, _)) = self.view.menu {
                self.finish_edit();
                self.select(row, Col::Name);
            }
        }
        if let Some((row, date)) = self.view.menu {
            response.context_menu(|ui| self.bar_menu(ui, row, date));
        }
    }

    fn bar_menu(&mut self, ui: &mut egui::Ui, row: usize, date: NaiveDate) {
        if let (Some(place), Some(task)) = (self.task_on(row), self.task_at(row)) {
            let (id, constraint, is_split) = (task.id, task.constraint, task_is_split(task));
            let item = |ui: &mut egui::Ui, on: bool, text: &str| {
                ui.add_enabled(on, egui::Button::new(text)).clicked()
            };
            let split = self.split_at(row, date);
            let text = format!("Split at {}", date.format("%a %d/%m/%Y"));
            if item(ui, split.is_some(), &text) {
                self.try_edit(|p| p.tasks[place].splits = split.unwrap_or_default());
            }
            if item(ui, is_split, "Join the pieces") {
                self.try_edit(|p| p.tasks[place].splits.clear());
            }
            if item(ui, constraint != Constraint::Asap, "Let it start as soon as it can") {
                self.try_edit(|p| p.tasks[place].constraint = Constraint::Asap);
            }
            let start = self.dates_of(row).map(|d| d.start);
            let locked = matches!(constraint, Constraint::MustStart(_));
            if item(ui, !locked && start.is_some(), "Lock it to this start date")
                && let Some(start) = start
            {
                self.try_edit(|p| p.tasks[place].constraint = Constraint::MustStart(start));
            }
            if item(ui, constraint != Constraint::Alap, "Start it as late as it can") {
                self.try_edit(|p| p.tasks[place].constraint = Constraint::Alap);
            }
            let linked = self.project.links.iter().any(|l| l.from == id || l.to == id);
            if item(ui, linked, "Remove its links") {
                self.try_edit(|p| p.links.retain(|l| l.from != id && l.to != id));
            }
            ui.separator();
        }
        if ui.button("Delete").clicked() {
            self.select(row, Col::Name);
            self.delete_task();
        }
    }

    /// The task's pauses with a new one-day pause that starts at the end of the day before.
    fn split_at(&self, row: usize, date: NaiveDate) -> Option<Vec<Split>> {
        let task = self.task_at(row)?;
        let calendar = self.project.calendar(task.calendar)?;
        let time = date.and_time(NaiveTime::MIN);
        // The work done by then is what every piece has done, without the pauses.
        let after: i64 = self.pieces(row).iter().map(|(a, b)| calendar.work_between(*a, time.min(*b))).sum();
        let after = u32::try_from(after).ok().filter(|a| (1..task.duration).contains(a))?;
        let mut splits: Vec<Split> = task.splits_in_use().collect();
        if splits.iter().any(|s| s.after == after) {
            return None; // already split here
        }
        splits.push(Split { after, gap: calendar.day_minutes.max(1) });
        splits.sort_by_key(|s| s.after);
        Some(splits)
    }

    fn pieces(&self, row: usize) -> Vec<(Time, Time)> {
        match self.dates_of(row) {
            Some(d) if d.pieces.is_empty() => vec![(d.start, d.finish)],
            Some(d) => d.pieces.clone(),
            None => vec![],
        }
    }

    /// What a press here would take hold of.
    fn what_is_at(&self, canvas: &Canvas, pos: Pos2) -> Option<Drag> {
        let row = canvas.row(pos.y).filter(|_| canvas.body.contains(pos))?;
        self.task_on(row)?; // a group's dates come from its tasks
        let bar = self.bar(canvas, row)?;
        for from_finish in [false, true] {
            if handle(bar, from_finish).distance(pos) <= 6.0 {
                return Some(Drag::Link { row, from_finish });
            }
        }
        if (pos.y - bar.center().y).abs() > HALF + 2.0 {
            return None;
        }
        if self.task_at(row)?.duration > 0 {
            let edge = bar.right() - (bar.width() / 3.0).min(6.0)..=bar.right() + 3.0;
            if edge.contains(&pos.x) && self.task_at(row)?.progress.is_none() {
                return Some(Drag::Resize { row });
            }
        }
        if !self.task_at(row)?.progress.is_none() {
            return None; // what has happened cannot be dragged
        }
        let pieces = self.pieces(row);
        let piece = pieces.iter().rposition(|p| canvas.x(p.0) - 3.0 <= pos.x)?;
        let (from, to) = (canvas.x(pieces[piece].0), canvas.x(pieces[piece].1));
        let on_it = pos.x <= to + 3.0 || bar.contains(pos) && pieces.len() == 1;
        on_it.then_some(Drag::Move { row, piece, grabbed: pos.x - from })
    }

    /// The date a dragged bar would start on, or the end of a stretched one.
    fn drag_date(&self, canvas: &Canvas, drag: Drag, pos: Pos2) -> Option<NaiveDate> {
        match drag {
            Drag::Move { row, piece, grabbed } => {
                // From the start of its day, so that a small nudge does not change the date.
                let start = self.pieces(row).get(piece)?.0;
                let into_day = canvas.x(start) - canvas.day_x(start.date());
                Some(canvas.midnight(pos.x - grabbed - into_day))
            }
            Drag::Resize { .. } => Some(canvas.midnight(pos.x)),
            _ => None,
        }
    }

    /// Where a link dropped here would arrive: the row, and whether at its finish.
    fn link_target(&self, canvas: &Canvas, row: usize, pos: Pos2) -> Option<(usize, bool)> {
        let target = canvas.row(pos.y).filter(|r| *r != row && canvas.body.contains(pos))?;
        self.task_on(target)?;
        let bar = self.bar(canvas, target)?;
        let near = bar.expand2(vec2(16.0, ROW / 2.0)).contains(pos);
        near.then_some((target, bar.width() > 20.0 && pos.x > bar.center().x))
    }

    fn drop_at(&mut self, canvas: &Canvas, drag: Drag, pos: Pos2) {
        let date = self.drag_date(canvas, drag, pos);
        let (Drag::Move { row, .. } | Drag::Resize { row } | Drag::Link { row, .. }) = drag else {
            return;
        };
        let Some(place) = self.task_on(row) else { return };
        match (drag, date) {
            (Drag::Move { row, piece: 0, .. }, Some(date)) => {
                if self.dates_of(row).is_some_and(|d| d.start.date() != date)
                    && let Err(e) = self.set_start(row, date)
                {
                    self.notice = Some(e);
                }
            }
            (Drag::Move { row, piece, .. }, Some(date)) => {
                let before = self.pieces(row)[piece - 1].1;
                let task = &self.project.tasks[place];
                let Some(calendar) = self.project.calendar(task.calendar) else { return };
                let gap = calendar.work_between(before, date.and_time(NaiveTime::MIN)).max(0) as u32;
                let mut splits: Vec<Split> = task.splits_in_use().collect();
                // Pushed up against the piece before, they become one again.
                if gap == 0 {
                    splits.remove(piece - 1);
                } else {
                    splits[piece - 1].gap = gap;
                }
                self.try_edit(|p| p.tasks[place].splits = splits);
            }
            (Drag::Resize { row }, Some(date)) => {
                let Some(&(start, finish)) = self.pieces(row).last() else { return };
                let task = &self.project.tasks[place];
                let Some(calendar) = self.project.calendar(task.calendar) else { return };
                if finish.date().succ_opt() == Some(date) {
                    return; // still the same day
                }
                let done = task.splits_in_use().last().map_or(0, |s| s.after);
                let work = calendar.work_between(start, date.and_time(NaiveTime::MIN)) as u32;
                let least = calendar.day_minutes.max(1);
                self.try_edit(|p| p.tasks[place].duration = done + if work == 0 { least } else { work });
            }
            (Drag::Link { row, from_finish }, _) => {
                let Some((target, at_finish)) = self.link_target(canvas, row, pos) else { return };
                let kind = match (from_finish, at_finish) {
                    (true, false) => LinkKind::FinishToStart,
                    (false, false) => LinkKind::StartToStart,
                    (true, true) => LinkKind::FinishToFinish,
                    (false, true) => LinkKind::StartToFinish,
                };
                let Some(to) = self.task_at(target).map(|t| t.id) else { return };
                let from = self.project.tasks[place].id;
                self.try_edit(|p| p.links.push(Link::new(from, to, kind)));
            }
            _ => {}
        }
    }

    /// Shows what would happen if the button was let go here.
    fn draw_drag(&self, ui: &egui::Ui, canvas: &Canvas, drag: Drag, pos: Pos2) {
        let painter = ui.painter_at(canvas.body);
        let colour = ui.visuals().text_color();
        let label = |x: f32, y: f32, text: String| {
            let font = FontId::proportional(12.0);
            let galley = painter.layout_no_wrap(text, font, colour);
            let at = pos2(x, y - ROW * 0.5 - galley.size().y);
            painter.rect_filled(
                Rect::from_min_size(at, galley.size()).expand(3.0),
                2.0,
                ui.visuals().window_fill,
            );
            painter.galley(at, galley, colour);
        };
        let outline = Stroke::new(1.5, colour);
        match (drag, self.drag_date(canvas, drag, pos)) {
            (Drag::Move { row, piece, .. }, Some(date)) => {
                let Some((start, finish)) = self.pieces(row).get(piece).copied() else { return };
                let by = canvas.day_x(date) - canvas.day_x(start.date());
                let y = canvas.y(row);
                let ghost = Rect::from_x_y_ranges(
                    canvas.x(start) + by..=canvas.x(finish) + by,
                    y - HALF..=y + HALF,
                );
                painter.rect_stroke(ghost, 2.0, outline, egui::StrokeKind::Outside);
                label(ghost.left(), y, date.format("Start %a %d/%m/%Y").to_string());
            }
            (Drag::Resize { row }, Some(date)) => {
                let Some(&(start, _)) = self.pieces(row).last() else { return };
                let (x, y) = (canvas.x(start), canvas.y(row));
                let end = canvas.day_x(date).max(x + 2.0);
                let ghost = Rect::from_x_y_ranges(x..=end, y - HALF..=y + HALF);
                painter.rect_stroke(ghost, 2.0, outline, egui::StrokeKind::Outside);
                let last = date.pred_opt().unwrap_or(date).max(start.date());
                label(end, y, last.format("Finish %a %d/%m/%Y").to_string());
            }
            (Drag::Link { row, from_finish }, _) => {
                let Some(bar) = self.bar(canvas, row) else { return };
                painter.line_segment([handle(bar, from_finish), pos], outline);
                if let Some((target, at_finish)) = self.link_target(canvas, row, pos)
                    && let Some(bar) = self.bar(canvas, target)
                    && let (Some(from), Some(to)) = (self.task_at(row), self.task_at(target))
                {
                    painter.rect_stroke(bar.expand(1.0), 2.0, outline, egui::StrokeKind::Outside);
                    let words = |finish| if finish { "finish" } else { "start" };
                    let text = format!(
                        "{} of \"{}\" to {} of \"{}\"",
                        words(from_finish),
                        from.name,
                        words(at_finish),
                        to.name
                    );
                    label(pos.x + 12.0, pos.y, text);
                }
            }
            _ => {}
        }
    }

    /// The dots to draw links from, on the row under the mouse.
    fn draw_handles(&self, ui: &egui::Ui, canvas: &Canvas, pos: Pos2) {
        let Some(row) = canvas.row(pos.y).filter(|_| canvas.body.contains(pos)) else { return };
        let Some(bar) = self.bar(canvas, row) else { return };
        if self.task_on(row).is_none() || !bar.expand2(vec2(24.0, HALF)).contains(pos) {
            return;
        }
        let painter = ui.painter_at(canvas.body);
        for from_finish in [false, true] {
            painter.circle(handle(bar, from_finish), 4.0, Color32::WHITE, Stroke::new(1.5, LINK));
        }
        ui.ctx().set_cursor_icon(match self.what_is_at(canvas, pos) {
            Some(Drag::Link { .. }) => egui::CursorIcon::Crosshair,
            Some(Drag::Resize { .. }) => egui::CursorIcon::ResizeHorizontal,
            Some(Drag::Move { .. }) => egui::CursorIcon::Grab,
            _ => return,
        });
    }

    fn pan(&mut self, by: egui::Vec2, scrolled: f32, height: f32) {
        self.view.left -= by.x as f64 / self.view.scale as f64;
        if by.y != 0.0 {
            let most = ((self.rows.len() + 1) as f32 * ROW - height).max(0.0);
            self.view.scroll_to = Some((scrolled - by.y).clamp(0.0, most));
        }
    }

    /// When the task or group on this row starts and finishes.
    fn span(&self, row: usize) -> Option<(Time, Time)> {
        if let Some(group) = self.group_on(row) {
            let dates = self.result.as_ref().ok()?.groups.get(&group.id)?;
            return Some((dates.start, dates.finish));
        }
        self.dates_of(row).map(|d| (d.start, d.finish))
    }

    /// The bar or milestone on the screen for a row.
    fn bar(&self, canvas: &Canvas, row: usize) -> Option<Rect> {
        let (start, finish) = self.span(row)?;
        let (from, to) = (canvas.x(start), canvas.x(finish));
        let y = canvas.y(row);
        Some(if self.task_at(row).is_some_and(|t| t.duration == 0) {
            Rect::from_center_size(pos2(from, y), vec2(2.0 * HALF, 2.0 * HALF))
        } else {
            // Zoomed far out, a bar must still be visible.
            Rect::from_x_y_ranges(from..=to.max(from + 2.0), y - HALF..=y + HALF)
        })
    }

    fn bar_at(&self, canvas: &Canvas, pos: Pos2) -> Option<usize> {
        let row = canvas.row(pos.y).filter(|_| canvas.body.contains(pos))?;
        self.bar(canvas, row)?.expand(3.0).contains(pos).then_some(row)
    }

    pub fn draw_chart(&self, ui: &egui::Ui, canvas: &Canvas) {
        let body = canvas.body;
        let head = Rect::from_x_y_ranges(body.x_range(), body.top() - HEADER..=body.top());
        let visuals = ui.visuals();
        let line = visuals.widgets.noninteractive.bg_stroke;
        let (from, to) = (canvas.time(body.left()).date(), canvas.time(body.right()).date());
        let painter = ui.painter_at(body);
        let count = self.rows.len();

        // Days off.
        let calendar = self.project.calendars.iter().find(|c| c.0 == self.project.default_calendar);
        if let Some((_, calendar)) = calendar
            && canvas.scale >= 3.0
        {
            for day in Unit::Day.cover(from, to).filter(|d| calendar.shifts_on(*d).is_empty()) {
                let x = canvas.day_x(day);
                let rect = Rect::from_x_y_ranges(x..=x + canvas.scale, body.y_range());
                painter.rect_filled(rect, 0.0, visuals.faint_bg_color.gamma_multiply(2.5));
            }
        }

        // Dates.
        let [upper, lower] = scales(canvas.scale);
        let heads = ui.painter_at(head);
        let middle = head.center().y;
        for (unit, format, y) in
            [(upper.0, upper.1, head.top()..=middle), (lower.0, lower.1, middle..=head.bottom())]
        {
            for date in unit.cover(from, to) {
                let x = canvas.day_x(date);
                heads.vline(x, y.clone(), line);
                if unit == lower.0 {
                    painter.vline(x, body.y_range(), Stroke::new(1.0, line.color.gamma_multiply(0.4)));
                }
                let text = date.format(format).to_string();
                // The first label stays readable when its start is off the left edge.
                let x = x.max(if unit == upper.0 { body.left() } else { x }) + 4.0;
                let y = (y.start() + y.end()) / 2.0;
                let clip = unit.next(date).map_or(head, |end| {
                    head.with_max_x(canvas.day_x(end).min(head.right()))
                });
                heads.with_clip_rect(clip.intersect(head)).text(
                    pos2(x, y),
                    Align2::LEFT_CENTER,
                    text,
                    FontId::proportional(12.0),
                    visuals.text_color(),
                );
            }
        }
        heads.hline(head.x_range(), middle, line);
        heads.hline(head.x_range(), head.bottom() - 0.5, line);

        let first = canvas.row(body.top()).unwrap_or(0);
        let last = canvas.row(body.bottom()).unwrap_or(0).min(count.saturating_sub(1));
        if self.cell.row < count {
            let y = canvas.y(self.cell.row);
            let rect = Rect::from_x_y_ranges(body.x_range(), y - ROW / 2.0..=y + ROW / 2.0);
            painter.rect_filled(rect, 0.0, visuals.selection.bg_fill.gamma_multiply(0.25));
        }
        let today = canvas.x(Local::now().naive_local());
        painter.vline(today, body.y_range(), Stroke::new(1.5, Color32::from_rgb(40, 160, 90)));

        if let Some(date) = self.project.progress_date {
            let x = canvas.x(date);
            let ends = [pos2(x, body.top()), pos2(x, body.bottom())];
            let orange = Stroke::new(1.5, Color32::from_rgb(235, 140, 50));
            painter.extend(Shape::dashed_line(&ends, orange, 5.0, 4.0));
        }

        let Ok(schedule) = &self.result else { return };
        let critical = |id: TaskId| schedule.tasks.get(&id).is_some_and(|t| t.critical);
        for (i, link) in self.project.links.iter().enumerate() {
            let Some((a, b)) = self.link_rows[i] else { continue };
            if a.max(b) < first || a.min(b) > last {
                continue;
            }
            let (Some(from), Some(to)) = (self.bar(canvas, a), self.bar(canvas, b)) else { continue };
            let (out, into) = match link.kind {
                LinkKind::FinishToStart => (1.0, -1.0),
                LinkKind::StartToStart => (-1.0, -1.0),
                LinkKind::FinishToFinish => (1.0, 1.0),
                LinkKind::StartToFinish => (-1.0, 1.0),
            };
            let side = |bar: Rect, which: f32| {
                if which > 0.0 { bar.right_center() } else { bar.left_center() }
            };
            let red = schedule.links[i].driving && critical(link.from) && critical(link.to);
            let colour = if red { CRITICAL } else { LINK };
            let points = link_line(side(from, out), out, side(to, into), into);
            let end = points[points.len() - 1];
            let along = (end - points[points.len() - 2]).normalized();
            painter.add(Shape::line(points, Stroke::new(1.0, colour)));
            let (back, across) = (end - along * 6.0, along.rot90() * 3.5);
            let arrow = vec![end, back + across, back - across];
            painter.add(Shape::convex_polygon(arrow, colour, Stroke::NONE));
        }

        for row in first..=last {
            let Some(bar) = self.bar(canvas, row) else { continue };
            let name = |text: &str| {
                painter.text(
                    pos2(bar.right() + 18.0, bar.center().y),
                    Align2::LEFT_CENTER,
                    text,
                    FontId::proportional(12.0),
                    visuals.text_color(),
                );
            };
            if let Some(group) = self.group_on(row) {
                // A bracket over what is inside.
                let (l, r, top) = (bar.left(), bar.right(), bar.top());
                let colour = Color32::from_gray(70);
                painter.rect_filled(Rect::from_x_y_ranges(l..=r, top..=top + 5.0), 0.0, colour);
                for (x, inward) in [(l, 5.0), (r, -5.0)] {
                    let tip = vec![pos2(x, top), pos2(x + inward, top + 5.0), pos2(x, top + 11.0)];
                    painter.add(Shape::convex_polygon(tip, colour, Stroke::NONE));
                }
                name(&group.name);
                continue;
            }
            let Some(task) = self.task_at(row) else { continue };
            if let Some((from, to)) = self.baseline_dates(task.id) {
                let (from, to, y) = (canvas.x(from), canvas.x(to), bar.bottom() + 1.0);
                let was = Rect::from_x_y_ranges(from..=to.max(from + 3.0), y..=y + 3.0);
                painter.rect_filled(was, 0.0, Color32::from_gray(140));
            }
            let red = if critical(task.id) { CRITICAL } else { NORMAL };
            let colour = self.tag_colour(task).unwrap_or(red);
            if task.duration == 0 {
                let (c, r) = (bar.center(), HALF + 1.0);
                let corners = [vec2(0.0, -r), vec2(r, 0.0), vec2(0.0, r), vec2(-r, 0.0)];
                let diamond = corners.map(|v| c + v).to_vec();
                painter.add(Shape::convex_polygon(diamond, colour, Stroke::NONE));
            } else {
                let pieces = self.pieces(row);
                if pieces.len() > 1 {
                    let dashes = Shape::dashed_line(
                        &[bar.left_center(), bar.right_center()],
                        Stroke::new(1.5, colour),
                        3.0,
                        3.0,
                    );
                    painter.extend(dashes);
                }
                // A dark stripe fills the pieces in turn as the work gets done.
                let widths: Vec<(f32, f32)> = pieces
                    .iter()
                    .map(|(a, b)| (canvas.x(*a), canvas.x(*b).max(canvas.x(*a) + 2.0)))
                    .collect();
                let all: f32 = widths.iter().map(|(a, b)| b - a).sum();
                let mut done = all * task.progress.percent as f32 / 100.0;
                for (from, to) in widths {
                    let piece = Rect::from_x_y_ranges(from..=to, bar.y_range());
                    painter.rect_filled(piece, 2.0, colour);
                    let part = done.min(to - from);
                    if part > 0.0 {
                        let stripe = Rect::from_x_y_ranges(from..=from + part, bar.center().y - 2.0..=bar.center().y + 2.0);
                        painter.rect_filled(stripe, 0.0, Color32::from_black_alpha(170));
                    }
                    done -= part;
                }
            }
            name(&task.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;

    use super::*;
    use crate::app::tests::{click, menu, start};
    use crate::files::tests::TempDir;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }
    fn canvas(h: &Harness<App>) -> Canvas {
        h.state().view.canvas.unwrap()
    }

    #[test]
    fn date_scales() {
        let cover = |unit: Unit, a, b| unit.cover(a, b).collect::<Vec<_>>();
        let (a, b) = (date(2025, 12, 30), date(2026, 2, 1));
        assert_eq!(cover(Unit::Month, a, b), [date(2025, 12, 1), date(2026, 1, 1), date(2026, 2, 1)]);
        assert_eq!(cover(Unit::Year, a, b), [date(2025, 1, 1), date(2026, 1, 1)]);
        assert_eq!(cover(Unit::Week, a, date(2026, 1, 5)), [date(2025, 12, 29), date(2026, 1, 5)]);
        // Labels must have room at every zoom, or they would run together.
        for (unit, days, width) in
            [(Unit::Day, 1.0, 17.0), (Unit::Week, 7.0, 17.0), (Unit::Month, 28.0, 25.0)]
        {
            let mut scale = *SCALES.start();
            while scale < *SCALES.end() {
                let [_, (lower, format)] = scales(scale);
                if lower == unit {
                    assert!(days * scale >= width, "{unit:?} {format} at {scale}");
                }
                scale *= 1.05;
            }
        }
    }

    #[test]
    fn places_and_dates_convert_both_ways() {
        let body = Rect::from_min_max(pos2(100.0, 50.0), pos2(500.0, 300.0));
        let c = Canvas { body, top: 50.0 - 3.0 * ROW, left: 20_000.25, scale: 12.0 };
        for x in [100.0, 250.0, 499.0] {
            assert!((c.x(c.time(x)) - x).abs() < 0.01);
        }
        for row in [0, 3, 9] {
            assert_eq!(c.row(c.y(row)), Some(row));
        }
        assert_eq!(c.row(c.top - 1.0), None);
    }

    #[test]
    fn link_lines_start_and_end_on_the_bars() {
        let drop = link_line(pos2(50.0, 11.0), 1.0, pos2(50.0, 35.0), -1.0);
        assert_eq!(*drop.last().unwrap(), pos2(53.0, 35.0 - HALF), "next to each other");
        for (from, to) in [(10.0, 100.0), (100.0, 10.0), (50.0, 49.0)] {
            for (out, into) in [(1.0, -1.0), (-1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let (a, b) = (pos2(from, 11.0), pos2(to, 55.0));
                let line = link_line(a, out, b, into);
                assert_eq!((line[0], line[line.len() - 1]), (a, b));
                assert!((line[1].x - a.x) * out > 0.0, "leaves away from the bar");
                assert!((line[line.len() - 2].x - b.x) * into > 0.0, "arrives from outside");
                assert!(line.windows(2).all(|w| w[0].x == w[1].x || w[0].y == w[1].y));
            }
        }
    }

    #[test]
    fn bars_line_up_with_the_list_and_can_be_clicked() {
        use egui_kittest::kittest::Queryable;
        let dir = TempDir::new("chart-rows");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        h.run_steps(3);
        for (row, name) in ["Site setup", "Foundations", "Frame", "Roof"].iter().enumerate() {
            let label = h.get_by_label(name).rect().center().y;
            assert!((label - canvas(&h).y(row)).abs() < 4.0, "{name}");
        }
        let c = canvas(&h);
        let bars: Vec<Rect> = (0..6).map(|r| h.state().bar(&c, r).unwrap()).collect();
        assert!(bars.iter().all(|b| c.body.contains_rect(*b)), "the whole job is in view");
        assert!(bars[1].left() > bars[0].right() && bars[2].left() > bars[1].right());

        let pos = bars[3].center();
        for pressed in [true, false] {
            h.event(egui::Event::PointerMoved(pos));
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.run_steps(3);
        assert_eq!(h.state().cell.row, 3);
    }

    #[test]
    fn zoom_keeps_the_middle_and_scrolling_moves_both_sides() {
        let dir = TempDir::new("chart-zoom");
        let mut h = start(&dir);
        h.state_mut()
            .edit(|p| {
                p.tasks = (1..=200)
                    .map(|i| engine::Task::new(TaskId(i), format!("Job {i}"), 480))
                    .collect();
            })
            .unwrap();
        h.run_steps(3);
        click(&mut h, "View");
        click(&mut h, "Fit whole job");
        let before = canvas(&h);
        let middle = before.body.center().x;
        click(&mut h, "Zoom in");
        let after = canvas(&h);
        assert!(after.scale > before.scale);
        assert!((after.time(middle) - before.time(middle)).num_minutes().abs() < 2);
        for _ in 0..40 {
            h.state_mut().zoom(0.5, None);
        }
        h.run_steps(2);
        assert_eq!(canvas(&h).scale, *SCALES.start());

        h.hover_at(before.body.center());
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -500.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(60);
        let c = canvas(&h);
        assert!(c.top < before.top - 400.0, "the wheel over the chart scrolls the list");
        use egui_kittest::kittest::Queryable;
        let row = c.row(c.body.center().y).unwrap();
        let label = h.get_by_label(&format!("Job {}", row + 1)).rect().center().y;
        assert!((label - c.y(row)).abs() < 4.0);
    }

    /// Presses, moves in steps and lets go, as a hand would.
    fn drag(h: &mut Harness<App>, places: impl Fn(&Harness<App>) -> (Pos2, Pos2)) {
        let (from, to) = places(h);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(from));
        h.event(button(from, true));
        for i in 1..=5 {
            h.event(egui::Event::PointerMoved(from.lerp(to, i as f32 / 5.0)));
        }
        h.event(button(to, false));
        h.run_steps(3);
        assert_eq!(h.state().view.drag, None);
    }
    fn bar(h: &Harness<App>, row: usize) -> Rect {
        h.state().bar(&canvas(h), row).unwrap()
    }
    fn house(dir: &TempDir) -> Harness<'static, App> {
        let mut h = start(dir);
        menu(&mut h, "Open example");
        h.run_steps(3);
        h
    }

    #[test]
    fn dragging_a_bar_moves_and_stretches_it() {
        let dir = TempDir::new("chart-drag");
        let mut h = house(&dir);
        let monday = h.state().project.start.date();
        let day = canvas(&h).scale;
        let start_of = |h: &Harness<App>, row| (h.state().dates_of(row).unwrap().start.date() - monday).num_days();

        let p = bar(&h, 4).center();
        assert_eq!(start_of(&h, 4), 2);
        drag(&mut h, |_| (p, p + vec2(day * 5.2, 0.0))); // Wednesday to Monday
        assert_eq!(start_of(&h, 4), 7);
        assert_eq!(h.state().project.tasks[4].duration, 3 * 480);
        drag(&mut h, |h| (bar(h, 4).center(), bar(h, 4).center() + vec2(day * 0.3, 0.0)));
        assert_eq!(h.state().undo.len(), 1, "a small nudge changes nothing");

        // Roof cannot go before Frame finishes, and says so.
        let p = bar(&h, 3).center();
        drag(&mut h, |_| (p, p - vec2(day * 4.0, 0.0)));
        assert!(h.state().notice.as_ref().unwrap().contains("has to wait"));

        let edge = bar(&h, 0).right_center() - vec2(2.0, 0.0);
        drag(&mut h, |_| (edge, edge + vec2(day * 2.0, 0.0)));
        assert_eq!(h.state().project.tasks[0].duration, 4 * 480);
        let b = bar(&h, 0);
        drag(&mut h, |_| (b.right_center() - vec2(2.0, 0.0), b.left_center() - vec2(60.0, 0.0)));
        assert_eq!(h.state().project.tasks[0].duration, 480, "never shorter than a day");

        // Empty chart: the view moves and the project does not.
        let (before, view) = (h.state().project.clone(), canvas(&h).left);
        let empty = canvas(&h).body.right_bottom() - vec2(80.0, 40.0);
        drag(&mut h, |_| (empty, empty - vec2(50.0, 0.0)));
        assert!(canvas(&h).left > view);
        assert_eq!(h.state().project, before);
    }

    #[test]
    fn links_are_drawn_from_the_dots() {
        let dir = TempDir::new("chart-link");
        let mut h = house(&dir);
        let count = h.state().project.links.len();
        // Garden's finish to the start and then the finish of Roof.
        drag(&mut h, |h| (handle(bar(h, 4), true), bar(h, 3).left_center() + vec2(4.0, 0.0)));
        let last = |h: &Harness<App>| *h.state().project.links.last().unwrap();
        assert_eq!(last(&h), Link::new(TaskId(5), TaskId(4), LinkKind::FinishToStart));
        drag(&mut h, |h| (handle(bar(h, 4), true), bar(h, 3).right_center() - vec2(4.0, 0.0)));
        assert_eq!(last(&h).kind, LinkKind::FinishToFinish);
        drag(&mut h, |h| (handle(bar(h, 4), false), bar(h, 3).left_center() + vec2(4.0, 0.0)));
        assert_eq!(last(&h).kind, LinkKind::StartToStart);
        assert_eq!(h.state().project.links.len(), count + 3);

        // A loop is refused, and letting go over nothing does nothing.
        drag(&mut h, |h| (handle(bar(h, 3), true), bar(h, 0).left_center() + vec2(4.0, 0.0)));
        assert!(h.state().notice.as_ref().unwrap().contains("forever"));
        drag(&mut h, |h| (handle(bar(h, 0), true), canvas(h).body.right_bottom() - vec2(50.0, 50.0)));
        assert_eq!(h.state().project.links.len(), count + 3);
    }

    #[test]
    fn a_task_can_be_split_pulled_apart_and_joined() {
        let dir = TempDir::new("chart-split");
        let mut h = house(&dir);
        let monday = h.state().project.start.date();
        let on = |h: &Harness<App>, row| -> Vec<(i64, i64)> {
            let day = |t: Time| (t.date() - monday).num_days();
            h.state().pieces(row).iter().map(|(a, b)| (day(*a), day(*b))).collect()
        };
        // Foundations: Wednesday to Tuesday. Split it on Friday.
        assert_eq!(on(&h, 1), [(2, 8)]);
        let splits = h.state().split_at(1, monday + Days::new(4)).unwrap();
        h.state_mut().edit(|p| p.tasks[1].splits = splits).unwrap();
        h.run_steps(2);
        assert_eq!(on(&h, 1), [(2, 3), (7, 9)]);
        assert_eq!(h.state().split_at(1, monday + Days::new(4)), None, "already split there");
        assert_eq!(h.state().split_at(1, monday), None, "nothing to cut off");

        let day = canvas(&h).scale;
        let second = pos2(canvas(&h).x(h.state().pieces(1)[1].0) + 8.0, canvas(&h).y(1));
        drag(&mut h, |_| (second, second + vec2(day, 0.0)));
        assert_eq!(on(&h, 1), [(2, 3), (8, 10)]);
        assert_eq!(h.state().project.tasks[1].duration, 5 * 480, "still five days of work");
        let edge = bar(&h, 1).right_center() - vec2(2.0, 0.0);
        drag(&mut h, |_| (edge, edge + vec2(day, 0.0)));
        assert_eq!(on(&h, 1), [(2, 3), (8, 11)]);
        assert_eq!(h.state().project.tasks[1].duration, 6 * 480);

        let second = pos2(canvas(&h).x(h.state().pieces(1)[1].0) + 8.0, canvas(&h).y(1));
        drag(&mut h, |_| (second, second - vec2(day * 4.0, 0.0)));
        assert_eq!(on(&h, 1).len(), 1, "pushed together again");
    }

    #[test]
    fn right_click_menu() {
        use egui_kittest::kittest::Queryable;
        let dir = TempDir::new("chart-menu");
        let mut h = house(&dir);
        let pos = bar(&h, 1).center();
        for pressed in [true, false] {
            h.event(egui::Event::PointerMoved(pos));
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.run_steps(5);
        h.get_by_label_contains("Split at").click();
        h.run_steps(5);
        assert_eq!(h.state().pieces(1).len(), 2);
    }

    #[test]
    fn random_mouse_moves_never_break_the_project() {
        let dir = TempDir::new("chart-random");
        let mut random = crate::text::tests::Random(11);
        let mut h = house(&dir);
        h.state_mut().select(1, Col::Name);
        h.state_mut().anchor = 2;
        h.state_mut().new_group();
        h.state_mut().finish_edit();
        let mut edits = 0;
        for _ in 0..500 {
            // Mostly on bars and their dots, as that is where things happen.
            let place = |h: &Harness<App>, random: &mut crate::text::tests::Random| {
                let body = canvas(h).body;
                let any = pos2(
                    body.left() + random.below(body.width() as usize) as f32,
                    body.top() + random.below(body.height() as usize) as f32,
                );
                let rows = h.state().rows.len();
                let bar = h.state().bar(&canvas(h), random.below(rows.max(1)));
                match (bar, random.below(5)) {
                    (Some(b), 0) => handle(b, true),
                    (Some(b), 1) => handle(b, false),
                    (Some(b), 2) => b.right_center() - vec2(2.0, 0.0),
                    (Some(b), 3) => b.left_center() + vec2(b.width() * 0.4, 0.0),
                    _ => any,
                }
            };
            let (from, to) = (place(&h, &mut random), place(&h, &mut random));
            let to = if random.below(2) == 0 { pos2(to.x, from.y) } else { to };
            match random.below(10) {
                0 => h.state_mut().step_back(),
                1 => h.state_mut().view.fit = true,
                2 => {
                    // What the right-click menu does.
                    let row = random.below(h.state().rows.len());
                    let date = canvas(&h).midnight(from.x);
                    let app = h.state_mut();
                    if let (Some(place), Some(splits)) = (app.task_on(row), app.split_at(row, date)) {
                        app.edit(|p| p.tasks[place].splits = splits).unwrap();
                    }
                }
                _ => drag(&mut h, |_| (from, to)),
            }
            h.step();
            let app = h.state();
            edits += app.unsaved as usize;
            assert_eq!(app.result, engine::schedule(&app.project));
            assert!(app.result.is_ok(), "{:?}", app.result);
            assert_eq!(app.project.tasks.len(), 6, "dragging never adds or removes tasks");
            let mut tidied = app.project.clone();
            tidied.tidy();
            assert_eq!(tidied, app.project);
            for t in app.project.tasks.iter().filter(|t| t.name != "Handover") {
                assert!(t.duration > 0, "a task cannot be dragged into a milestone");
                assert_eq!(t.splits, t.splits_in_use().collect::<Vec<_>>());
            }
        }
        assert!(edits > 50 && !h.state().project.links.is_empty());
    }
}
