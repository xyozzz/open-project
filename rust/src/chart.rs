//! The bar chart: one bar per task beside its row in the list, against a calendar.

use chrono::{Datelike, Days, Local, Months, NaiveDate, NaiveDateTime, NaiveTime};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};
use engine::{LinkKind, TaskId, Time};

use crate::app::App;
use crate::list::{Cell, Col, HEADER, ROW};

const NORMAL: Color32 = Color32::from_rgb(70, 130, 200);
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
    canvas: Option<Canvas>,
}

impl Default for View {
    fn default() -> Self {
        View { left: 0.0, scale: 20.0, fit: true, scroll_to: None, canvas: None }
    }
}

/// Turns dates and rows into places on the screen, and back.
#[derive(Clone, Copy, Debug)]
struct Canvas {
    /// The part with bars, below the dates.
    body: Rect,
    /// Where the top of row 0 is, which may be scrolled out of sight.
    top: f32,
    left: f64,
    scale: f32,
}

fn days(time: Time) -> f64 {
    time.and_utc().timestamp() as f64 / 86400.0
}

impl Canvas {
    fn x(&self, time: Time) -> f32 {
        self.body.left() + ((days(time) - self.left) * self.scale as f64) as f32
    }
    fn day_x(&self, date: NaiveDate) -> f32 {
        self.x(date.and_time(NaiveTime::MIN))
    }
    fn time(&self, x: f32) -> Time {
        let days = self.left + (x - self.body.left()) as f64 / self.scale as f64;
        chrono::DateTime::from_timestamp((days * 86400.0) as i64, 0).unwrap_or_default().naive_utc()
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
        ui.weak("On the chart: drag to move, Ctrl+wheel to zoom, Shift+wheel to go sideways");
    }

    pub fn dates_of(&self, row: usize) -> Option<&engine::TaskDates> {
        self.result.as_ref().ok()?.tasks.get(&self.project.tasks.get(row)?.id)
    }

    fn centre_on(&mut self, time: NaiveDateTime) {
        if let Some(canvas) = self.view.canvas {
            self.view.left = days(time) - (canvas.body.width() / 2.0 / canvas.scale) as f64;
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
        let start = self.project.start;
        let mut range = (start, start + chrono::TimeDelta::days(14));
        if let Ok(schedule) = &self.result
            && !self.project.tasks.is_empty()
        {
            let first = schedule.tasks.values().map(|t| t.start).min().unwrap_or(start);
            let last = schedule.tasks.values().map(|t| t.finish).max().unwrap_or(start);
            range = (first, last.max(first + chrono::TimeDelta::days(1)));
        }
        // Room for the last task's name.
        let (before, after) = (16.0, 110.0);
        let room = (width - before - after).max(50.0);
        let length = (days(range.1) - days(range.0)) as f32;
        self.view.scale = (room / length).clamp(*SCALES.start(), 60.0);
        self.view.left = days(range.0) - (before / self.view.scale) as f64;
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
        if response.dragged() {
            self.pan(response.drag_delta(), scrolled, rows.height());
        }

        let canvas =
            Canvas { body, top: rows.top() - scrolled, left: self.view.left, scale: self.view.scale };
        self.view.canvas = Some(canvas);
        self.draw_chart(ui, &canvas);

        let row_at = |p: Pos2| canvas.row(p.y).filter(|r| body.contains(p) && *r < self.project.tasks.len());
        let hovered = response.hover_pos().filter(|_| !response.dragged());
        if let Some(row) = hovered.and_then(|p| self.bar_at(&canvas, p)) {
            let task = &self.project.tasks[row];
            if let Some(d) = self.dates_of(row) {
                let text = format!(
                    "{}\n{} to {}",
                    task.name,
                    d.start.format("%a %d/%m/%Y %H:%M"),
                    d.finish.format("%a %d/%m/%Y %H:%M"),
                );
                response.clone().on_hover_text_at_pointer(text);
            }
        }
        if response.clicked()
            && let Some(row) = response.interact_pointer_pos().and_then(row_at)
        {
            self.finish_edit();
            self.cell = Cell { row, col: Col::Name };
            self.focus_list(ui.ctx());
        }
    }

    fn pan(&mut self, by: egui::Vec2, scrolled: f32, height: f32) {
        self.view.left -= by.x as f64 / self.view.scale as f64;
        if by.y != 0.0 {
            let most = ((self.project.tasks.len() + 1) as f32 * ROW - height).max(0.0);
            self.view.scroll_to = Some((scrolled - by.y).clamp(0.0, most));
        }
    }

    /// The bar or milestone on the screen for a row.
    fn bar(&self, canvas: &Canvas, row: usize) -> Option<Rect> {
        let dates = self.dates_of(row)?;
        let (from, to) = (canvas.x(dates.start), canvas.x(dates.finish));
        let y = canvas.y(row);
        Some(if self.project.tasks[row].duration == 0 {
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

    fn draw_chart(&self, ui: &egui::Ui, canvas: &Canvas) {
        let body = canvas.body;
        let head = Rect::from_x_y_ranges(body.x_range(), body.top() - HEADER..=body.top());
        let visuals = ui.visuals();
        let line = visuals.widgets.noninteractive.bg_stroke;
        let (from, to) = (canvas.time(body.left()).date(), canvas.time(body.right()).date());
        let painter = ui.painter_at(body);
        let count = self.project.tasks.len();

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
            let end = side(to, into);
            let points = link_line(side(from, out), out, end, into);
            painter.add(Shape::line(points, Stroke::new(1.0, colour)));
            let back = end.x + into * 6.0;
            let arrow = vec![end, pos2(back, end.y - 3.5), pos2(back, end.y + 3.5)];
            painter.add(Shape::convex_polygon(arrow, colour, Stroke::NONE));
        }

        for row in first..=last {
            let (Some(bar), Some(task)) = (self.bar(canvas, row), self.project.tasks.get(row)) else {
                continue;
            };
            let colour = if critical(task.id) { CRITICAL } else { NORMAL };
            if task.duration == 0 {
                let (c, r) = (bar.center(), HALF + 1.0);
                let corners = [vec2(0.0, -r), vec2(r, 0.0), vec2(0.0, r), vec2(-r, 0.0)];
                let diamond = corners.map(|v| c + v).to_vec();
                painter.add(Shape::convex_polygon(diamond, colour, Stroke::NONE));
            } else {
                painter.rect_filled(bar, 2.0, colour);
            }
            painter.text(
                pos2(bar.right() + 8.0, bar.center().y),
                Align2::LEFT_CENTER,
                &task.name,
                FontId::proportional(12.0),
                visuals.text_color(),
            );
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
        for (from, to) in [(10.0, 100.0), (100.0, 10.0), (50.0, 50.0)] {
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
}
