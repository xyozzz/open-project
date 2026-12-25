//! What the job costs, when the money is needed, and whether it is going to plan.

use chrono::{Datelike, Months, NaiveDate};
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Shape, Stroke, pos2};
use engine::Project;
use engine::costs::{Earned, Money, baseline_by_day, by_day, earned};

use crate::app::App;
use crate::chart::NORMAL;
use crate::text::DATE;

const BASELINE: Color32 = Color32::from_gray(140);
const SPENT: Color32 = Color32::from_rgb(235, 140, 50);
const BAD: Color32 = Color32::from_rgb(210, 70, 60);
const GOOD: Color32 = Color32::from_rgb(40, 140, 80);

/// The sums behind the money screen, worked out only when it is looked at.
pub struct Cash {
    /// The cost up to and including each day.
    plan: Vec<(NaiveDate, f64)>,
    baseline: Vec<(NaiveDate, f64)>,
    /// The cost in each month, by its first day.
    months: Money,
    /// The baseline compared with, and how it is going if the progress date is known.
    against: Option<(String, Option<Earned>)>,
}

/// "1234.5" becomes "£1,234.50".
pub fn show_money(project: &Project, amount: f64) -> String {
    let pennies = (amount.abs() * 100.0).round() as u128;
    let (whole, part) = ((pennies / 100).to_string(), pennies % 100);
    let mut text = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    if part > 0 {
        text.push_str(&format!(".{part:02}"));
    }
    format!("{}{}{text}", if amount < 0.0 && pennies > 0 { "-" } else { "" }, project.currency)
}

/// Reads "1200", "£1,200.50" and "1 200". A comma must be followed by three digits, so that
/// "12,50" is not taken for 1250.
pub fn read_money(project: &Project, text: &str) -> Option<f64> {
    let text = text.trim();
    let text = text.strip_prefix(project.currency.trim()).unwrap_or(text);
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let (whole, part) = text.split_once('.').unwrap_or((&text, ""));
    let mut groups = whole.split(',');
    let first = groups.next()?;
    if (whole.contains(',') && first.is_empty()) || groups.any(|g| g.len() != 3) {
        return None;
    }
    let digits = |t: &str| t.chars().all(|c| c.is_ascii_digit());
    let whole = whole.replace(',', "");
    if !digits(&whole) || !digits(part) || (whole.is_empty() && part.is_empty()) {
        return None;
    }
    format!("0{whole}.{part}0").parse().ok().filter(|n| *n <= 1e12)
}

fn running(money: &Money) -> Vec<(NaiveDate, f64)> {
    let mut sum = 0.0;
    money
        .iter()
        .map(|(day, n)| {
            sum += n;
            (*day, sum)
        })
        .collect()
}

/// The total by the end of a day.
fn total_by(running: &[(NaiveDate, f64)], day: NaiveDate) -> f64 {
    let count = running.partition_point(|(d, _)| *d <= day);
    count.checked_sub(1).map_or(0.0, |i| running[i].1)
}

impl App {
    fn work_out_cash(&mut self) {
        let Ok(schedule) = &self.result else { return };
        if self.cash.is_some() {
            return;
        }
        let p = &self.project;
        let days = by_day(p, schedule);
        let mut months = Money::new();
        for (day, n) in &days {
            *months.entry(day.with_day(1).unwrap_or(*day)).or_default() += n;
        }
        let chosen = p.baselines.iter().find(|b| Some(&b.name) == self.settings.baseline.as_ref());
        let baseline = chosen.or(p.baselines.last());
        self.cash = Some(Cash {
            plan: running(&days),
            baseline: baseline.map(|b| running(&baseline_by_day(p, b))).unwrap_or_default(),
            months,
            against: baseline
                .map(|b| (b.name.clone(), p.progress_date.map(|date| earned(p, b, date)))),
        });
    }

    pub fn money_table(&mut self, ui: &mut egui::Ui) {
        self.work_out_cash();
        let Some(cash) = &self.cash else { return };
        let money = |n: f64| show_money(&self.project, n);
        let total: f64 = self.costs.iter().sum();
        let spent: f64 = self.spent.iter().sum();
        let line = |ui: &mut egui::Ui, name: &str, value: egui::RichText, help: &str| {
            ui.label(name);
            ui.label(value.strong());
            ui.weak(help);
            ui.end_row();
        };
        egui::Grid::new("money").num_columns(3).spacing([16.0, 5.0]).show(ui, |ui| {
            line(ui, "The plan costs", money(total).into(), "People, machines, materials and extra costs");
            line(ui, "Spent so far", money(spent).into(), "What you typed, or worked out from how much is done");
            let Some((name, Some(e))) = &cash.against else { return };
            line(ui, "Budget", money(e.budget).into(), &format!("From the baseline \"{name}\""));
            line(ui, "Should be done", money(e.planned).into(), "Budget of the work planned up to the progress date");
            line(ui, "Is done", money(e.earned).into(), "Budget of the work that is really done");
            let score = |n: Option<f64>, good: &'static str, bad: &'static str| match n {
                None => ("-".into(), "Not known yet"),
                // What is shown as 1.00 counts as on plan.
                Some(n) if n < 0.995 => (egui::RichText::new(format!("{n:.2}")).color(BAD), bad),
                Some(n) => (egui::RichText::new(format!("{n:.2}")).color(GOOD), good),
            };
            let (n, help) = score(e.speed(), "On time or ahead (1 is on plan)", "Behind the plan (1 is on plan)");
            line(ui, "Speed", n, help);
            let (n, help) = score(e.value(), "On budget or better (1 is on budget)", "Over budget (1 is on budget)");
            line(ui, "Value for money", n, help);
            if let Some(n) = e.forecast() {
                line(ui, "Likely final cost", money(n).into(), "If the rest goes like the work so far");
            }
        });
        ui.add_space(6.0);
        match &cash.against {
            None => drop(ui.weak("Save a baseline in the Project tab to see if you are on budget")),
            Some((_, None)) => drop(ui.weak("Set the progress date in the Project tab to see if you are on budget")),
            _ => {}
        }
    }

    /// The money needed so far on each day, under the same dates as the chart.
    pub fn money_graph(&mut self, ui: &mut egui::Ui, area: Rect) {
        self.work_out_cash();
        let (Some(canvas), Some(cash)) = (self.view.canvas, &self.cash) else { return };
        let area = Rect::from_x_y_ranges(canvas.body.x_range(), area.y_range());
        let painter = ui.painter_at(area);
        let text = ui.visuals().text_color();
        let thin = ui.visuals().widgets.noninteractive.bg_stroke;
        painter.vline(area.left(), area.y_range(), thin);
        let font = FontId::proportional(12.0);

        let mut x = area.left() + 6.0;
        let mut key = |name: &str, colour: Color32| {
            let at = pos2(x, area.top() + 2.0);
            x = painter.text(at, Align2::LEFT_TOP, name, font.clone(), colour).right() + 14.0;
        };
        key("Cost so far in the plan", NORMAL);
        if !cash.baseline.is_empty() {
            key("in the baseline", BASELINE);
        }
        let spent: f64 = self.spent.iter().sum();
        let date = self.project.progress_date.filter(|_| spent > 0.0);
        if date.is_some() {
            key("really spent", SPENT);
        }
        key("Boxes: each month", text.gamma_multiply(0.6));

        let last = |line: &[(NaiveDate, f64)]| line.last().map_or(0.0, |l| l.1);
        let most = last(&cash.plan).max(last(&cash.baseline)).max(if date.is_some() { spent } else { 0.0 });
        if most <= 0.0 {
            return;
        }
        let (top, bottom) = (area.top() + 26.0, area.bottom() - 4.0);
        let y = |n: f64| bottom - ((n / most) as f32) * (bottom - top);
        let (from, to) = (canvas.time(area.left()).date(), canvas.time(area.right()).date());

        for (month, n) in &cash.months {
            let Some(end) = month.checked_add_months(Months::new(1)).filter(|e| *e >= from) else { continue };
            if *month > to {
                break;
            }
            let (l, r) = (canvas.day_x(*month) + 1.0, canvas.day_x(end) - 1.0);
            let rect = Rect::from_x_y_ranges(l..=r.max(l + 1.0), y(*n)..=bottom);
            painter.rect_filled(rect, 0.0, NORMAL.gamma_multiply(0.18));
        }
        let draw = |line: &[(NaiveDate, f64)], stroke: Stroke| {
            // One more point on each side, so that the line runs to the edges.
            let first = line.partition_point(|(d, _)| *d < from).saturating_sub(1);
            let end = (line.partition_point(|(d, _)| *d <= to) + 1).min(line.len());
            let mut points = vec![];
            if let (0, Some((day, _))) = (first, line.first()) {
                points.push(pos2(canvas.day_x(*day), bottom));
            }
            for (day, n) in line.get(first..end).unwrap_or_default() {
                points.push(pos2(canvas.day_x(*day) + canvas.scale, y(*n)));
            }
            if end == line.len()
                && let Some(p) = points.last().copied().filter(|p| p.x < area.right())
            {
                points.push(pos2(area.right(), p.y));
            }
            painter.add(Shape::line(points, stroke));
        };
        draw(&cash.baseline, Stroke::new(1.5, BASELINE));
        draw(&cash.plan, Stroke::new(2.0, NORMAL));
        if let Some(date) = date {
            painter.circle_filled(pos2(canvas.x(date), y(spent)), 4.5, SPENT);
        }
        painter.hline(area.x_range(), bottom, thin);

        let response = ui.interact(area, ui.scope_id().with("money graph"), Sense::hover());
        if let Some(day) = response.hover_pos().map(|p| canvas.time(p.x).date()) {
            let month = day.with_day(1).and_then(|m| cash.months.get(&m)).copied().unwrap_or(0.0);
            let money = |n: f64| show_money(&self.project, n);
            let mut text = format!(
                "By the end of {}: {}\nIn {}: {}",
                day.format(DATE),
                money(total_by(&cash.plan, day)),
                day.format("%B"),
                money(month),
            );
            if !cash.baseline.is_empty() {
                text += &format!("\nBaseline by then: {}", money(total_by(&cash.baseline, day)));
            }
            response.on_hover_text_at_pointer(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::app::tests::{click, menu, start};
    use crate::files::tests::TempDir;
    use crate::list::Col;

    #[test]
    fn money_text() {
        let p = crate::new_project();
        for (n, text) in [
            (0.0, "£0"), (999.0, "£999"), (1000.0, "£1,000"), (1234567.5, "£1,234,567.50"),
            (0.05, "£0.05"), (1e12, "£1,000,000,000,000"), (0.001, "£0"),
        ] {
            assert_eq!(show_money(&p, n), text);
            if n != 0.001 {
                assert_eq!(read_money(&p, text), Some(n), "{text}");
            }
        }
        for (text, n) in [("1200", 1200.0), ("1 200.5", 1200.5), (".5", 0.5), ("12,000", 12000.0)] {
            assert_eq!(read_money(&p, text), Some(n), "{text}");
        }
        for text in ["", "£", "12,50", ",100", "1,2,3", "-5", "abc", "1.2.3", "1e5", "inf", "9999999999999"] {
            assert_eq!(read_money(&p, text), None, "{text}");
        }
    }

    #[test]
    fn costs_spending_and_the_budget() {
        let dir = TempDir::new("money");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        let app = h.state_mut();
        app.edit(|p| {
            for r in &mut p.resources {
                r.rate = if r.name == "Concrete" { 100.0 } else { 200.0 };
            }
        })
        .unwrap();
        // Two builders and a digger for two days.
        assert_eq!(app.cell_text(0, Col::Cost), "£1,200");
        assert_eq!(app.cell_text(1, Col::Cost), "£4,200", "5 days, and 12 of concrete");
        app.type_cost(5, "£250.50").unwrap();
        assert_eq!((app.cell_text(5, Col::Extra), app.cell_text(5, Col::Cost)), ("£250.50".into(), "£250.50".into()));
        assert!(app.type_cost(5, "lots").is_err());
        app.save_baseline("Agreed".into());

        app.set_done(0, 100).unwrap();
        assert_eq!(app.cell_text(0, Col::Spent), "", "not typed");
        app.type_spent(0, "1500").unwrap();
        let date = app.dates_of(1).unwrap().start;
        app.edit(|p| p.progress_date = Some(date)).unwrap();
        app.select(0, Col::Name);
        app.anchor = 1;
        app.new_group();
        app.finish_edit();
        assert_eq!((app.cell_text(0, Col::Cost), app.cell_text(0, Col::Spent)), ("£5,400".into(), "£1,500".into()));

        click(&mut h, "Allocation");
        click(&mut h, "Money");
        h.run_steps(3);
        h.get_by_label("Over budget (1 is on budget)");
        h.get_by_label("On time or ahead (1 is on plan)");
        h.get_by_label("0.80"); // 1200 of work for 1500
        let total: f64 = h.state().costs.iter().sum();
        assert_eq!(h.state().cash.as_ref().unwrap().plan.last().unwrap().1.round(), total.round());
        h.state_mut().step_back(); // no group
        h.state_mut().step_back(); // no progress date
        h.run_steps(3);
        h.get_by_label_contains("Set the progress date");
    }
}
