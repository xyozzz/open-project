//! People, machines and materials: who is on each task, and whether there are enough of them.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use chrono::NaiveDate;
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke};
use engine::resources::{Levelled, Usage, level, overloads, usage};
use engine::{Assignment, Error, Project, Resource, ResourceId, ResourceKind, Task};

use crate::app::App;
use crate::calendars::live_box;
use crate::chart::NORMAL;
use crate::money::{read_money, show_money};
use crate::text::{DATE, explain};

const OVER: Color32 = Color32::from_rgb(210, 70, 60);
const KINDS: [(ResourceKind, &str); 3] = [
    (ResourceKind::Person, "Person"),
    (ResourceKind::Machine, "Machine"),
    (ResourceKind::Material, "Material"),
];

/// What is needed each day, worked out only when it is looked at.
pub struct Needs {
    pub usage: Usage,
    pub over: HashSet<(ResourceId, NaiveDate)>,
}

pub type Levelling = Receiver<Result<Levelled, Error>>;

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Reads an amount such as "2" or "0.5".
pub fn read_amount(text: &str) -> Option<f64> {
    let amount: f64 = text.trim().parse().ok()?;
    (amount.is_finite() && (0.0..=1e9).contains(&amount)).then_some(amount)
}

/// At most two decimals, without needless zeros.
pub fn show_amount(amount: f64) -> String {
    ((amount * 100.0).round() / 100.0).to_string()
}

pub fn show_resources(project: &Project, task: &Task) -> String {
    let parts = task.resources.iter().filter_map(|a| {
        let r = project.resources.iter().find(|r| r.id == a.resource)?;
        Some(if a.amount == 1.0 { r.name.clone() } else { format!("{} x{}", r.name, a.amount) })
    });
    parts.collect::<Vec<_>>().join(", ")
}

/// Reads "Joiner x2, Digger, Concrete 30" into names and amounts.
pub fn read_resources(project: &Project, text: &str) -> Result<Vec<(String, f64)>, String> {
    let mut found: Vec<(String, f64)> = vec![];
    for item in text.split([',', ';']).map(str::trim).filter(|i| !i.is_empty()) {
        let known = project.resources.iter().any(|r| same(&r.name, item));
        // The number is the last word, unless that is part of a name already in use.
        let split = item.rsplit_once(char::is_whitespace).filter(|_| !known).and_then(|(name, last)| {
            let number = last.strip_prefix(['x', 'X']).unwrap_or(last);
            Some((name.trim(), read_amount(number)?))
        });
        let (name, amount) = split.unwrap_or((item, 1.0));
        if amount <= 0.0 {
            return Err(format!("How many of \"{name}\"? Type a number above 0"));
        }
        if found.iter().any(|f| same(&f.0, name)) {
            return Err(format!("\"{name}\" is listed twice"));
        }
        found.push((name.into(), amount));
    }
    Ok(found)
}

fn new_id(project: &Project) -> ResourceId {
    ResourceId(project.resources.iter().map(|r| r.id.0).max().unwrap_or(0).saturating_add(1))
}

/// Names not used before become new people.
pub fn set_resources(project: &mut Project, place: usize, wanted: Vec<(String, f64)>) {
    let mut assigned = vec![];
    for (name, amount) in wanted {
        let known = project.resources.iter().find(|r| same(&r.name, &name)).map(|r| r.id);
        let resource = known.unwrap_or_else(|| {
            let id = new_id(project);
            let available = amount.ceil().max(1.0);
            project.resources.push(Resource { id, name, kind: ResourceKind::Person, available, rate: 0.0 });
            id
        });
        assigned.push(Assignment { resource, amount });
    }
    project.tasks[place].resources = assigned;
}

impl App {
    pub fn type_resources(&mut self, place: usize, text: &str) -> Result<(), String> {
        let wanted = read_resources(&self.project, text)?;
        let before = self.project.resources.len();
        self.edit(|p| set_resources(p, place, wanted))?;
        let new: Vec<&str> =
            self.project.resources.iter().skip(before).map(|r| r.name.as_str()).collect();
        if !new.is_empty() {
            let text = format!("New: {}. The Allocation tab says how many you have", new.join(", "));
            self.notice = Some(text);
        }
        Ok(())
    }

    fn work_out_needs(&mut self) {
        if self.needs.is_none()
            && let Ok(schedule) = &self.result
        {
            let usage = usage(&self.project, schedule);
            let over = overloads(&self.project, &usage).into_iter().collect();
            self.needs = Some(Needs { usage, over });
        }
    }

    pub fn allocation_buttons(&mut self, ui: &mut egui::Ui) {
        ui.selectable_value(&mut self.money, false, "People and machines");
        ui.selectable_value(&mut self.money, true, "Money");
        ui.separator();
        if self.money {
            ui.weak("Type prices under People and machines, and fixed prices as an extra cost in the list");
            return;
        }
        self.work_out_needs();
        if ui.button("Add person, machine or material").clicked() {
            self.add_resource();
        }
        let over = self.needs.as_ref().map_or(0, |n| n.over.len());
        let fix = ui.add_enabled(over > 0, egui::Button::new("Fix overloads"));
        let help = "Delays tasks until there are enough people and machines. Undo brings the old dates back";
        if fix.on_hover_text(help).on_disabled_hover_text("Nothing is overloaded").clicked() {
            self.finish_edit();
            self.start_levelling(ui.ctx());
        }
        ui.separator();
        self.work_out_needs(); // a button may have changed the project
        let over = self.needs.iter().flat_map(|n| &n.over);
        let who: HashSet<ResourceId> = over.map(|o| o.0).collect();
        if !who.is_empty() {
            let names = self.project.resources.iter().filter(|r| who.contains(&r.id));
            let names: Vec<&str> = names.map(|r| r.name.as_str()).take(4).collect();
            ui.colored_label(OVER, format!("Not enough: {}", names.join(", ")));
        } else {
            ui.weak("Type who and what each task needs in the list, like Joiner x2, Digger");
        }
    }

    fn add_resource(&mut self) {
        self.finish_edit();
        let name = (1..)
            .map(|n| if n == 1 { "New one".to_owned() } else { format!("New one ({n})") })
            .find(|n| !self.project.resources.iter().any(|r| same(&r.name, n)))
            .expect("there is always a free number");
        let id = new_id(&self.project);
        self.try_edit(|p| {
            p.resources.push(Resource { id, name, kind: ResourceKind::Person, available: 1.0, rate: 0.0 });
        });
        self.resource = Some(id);
    }

    fn delete_resource(&mut self, id: ResourceId) {
        self.try_edit(|p| {
            p.resources.retain(|r| r.id != id);
            for t in &mut p.tasks {
                t.resources.retain(|a| a.resource != id);
            }
        });
    }

    fn change_resource(&mut self, id: ResourceId, typing: &str, change: impl FnOnce(&mut Resource)) {
        self.edit_typing(&format!("resource {} {typing}", id.0), |p| {
            if let Some(r) = p.resources.iter_mut().find(|r| r.id == id) {
                change(r);
            }
        });
    }

    /// Runs on its own thread, as a big job can take a while.
    fn start_levelling(&mut self, ctx: &egui::Context) {
        let (send, answer) = channel();
        let (project, ctx) = (self.project.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = send.send(level(&project));
            ctx.request_repaint();
        });
        self.levelling = Some(answer);
        self.finish_levelling(Duration::from_millis(150));
    }

    pub fn finish_levelling(&mut self, wait: Duration) {
        let Some(answer) = &self.levelling else { return };
        let answer = match answer.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => return,
            Err(RecvTimeoutError::Disconnected) => None,
            Ok(answer) => Some(answer),
        };
        self.levelling = None;
        self.notice = Some(match answer {
            None => "Something went wrong, so nothing was changed".into(),
            Some(Err(e)) => explain(&e, &self.project),
            Some(Ok(Levelled { project, moved, left })) => {
                let refused = self.edit(|p| *p = project).err();
                let tasks = if moved.len() == 1 { "1 task".into() } else { format!("{} tasks", moved.len()) };
                refused.unwrap_or(match left {
                    0 => format!("Delayed {tasks}. There are enough people and machines now"),
                    _ => format!("Delayed {tasks}. The rest needs more people or machines than you have"),
                })
            }
        });
    }

    pub fn levelling_window(&mut self, ctx: &egui::Context) {
        if self.levelling.is_none() {
            return;
        }
        egui::Modal::new(egui::Id::unique("levelling")).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Finding dates when there are enough people and machines…");
            });
            ui.add_space(8.0);
            if ui.button("Stop").clicked() {
                self.levelling = None;
            }
        });
    }

    /// The table under the list. Clicking a line shows its graph.
    pub fn resource_table(&mut self, ui: &mut egui::Ui) {
        self.work_out_needs();
        if !self.project.resources.iter().any(|r| Some(r.id) == self.resource) {
            self.resource = self.project.resources.first().map(|r| r.id);
        }
        if self.project.resources.is_empty() {
            ui.weak("Nobody yet. Type names in the \"Who and what\" column, or press Add.");
            return;
        }
        let resources = self.project.resources.clone();
        let mut delete = None;
        egui::Grid::new("resources").striped(true).num_columns(7).show(ui, |ui| {
            for title in ["Graph", "Name", "Kind", "You have", "Most needed", "Price", ""] {
                ui.strong(title);
            }
            ui.end_row();
            for r in &resources {
                ui.radio_value(&mut self.resource, Some(r.id), "");
                let free = |text: &str| {
                    !text.trim().is_empty()
                        && !text.contains([',', ';'])
                        && !resources.iter().any(|o| o.id != r.id && same(&o.name, text))
                };
                let key = format!("resource name {}", r.id.0);
                let typed = ui.horizontal(|ui| {
                    ui.set_min_width(140.0);
                    live_box(ui, &key, r.name.clone(), 130.0, "Name", free).0
                });
                let typed = typed.inner;
                if let Some(name) = typed {
                    self.change_resource(r.id, "name", |r| r.name = name.trim().into());
                }
                let mut kind = r.kind;
                let text = KINDS.iter().find(|k| k.0 == kind).map_or("", |k| k.1);
                egui::ComboBox::from_id_salt(("kind", r.id.0)).width(80.0).selected_text(text).show_ui(ui, |ui| {
                    for (k, name) in KINDS {
                        ui.selectable_value(&mut kind, k, name);
                    }
                });
                if kind != r.kind {
                    self.change_resource(r.id, "kind", |r| r.kind = kind);
                }
                let days = self.needs.as_ref().and_then(|n| n.usage.get(&r.id));
                let total: f64 = days.into_iter().flatten().map(|d| d.1).sum();
                let most = days.into_iter().flatten().map(|d| *d.1).fold(0.0, f64::max);
                if r.kind == ResourceKind::Material {
                    ui.weak("as needed");
                    ui.label(format!("{} in total", show_amount(total)));
                } else {
                    let key = format!("resource have {}", r.id.0);
                    let good = |t: &str| read_amount(t).is_some();
                    let (typed, _) = live_box(ui, &key, show_amount(r.available), 50.0, "", good);
                    if let Some(n) = typed.as_deref().and_then(read_amount) {
                        self.change_resource(r.id, "have", |r| r.available = n);
                    }
                    let over = self.needs.as_ref().is_some_and(|n| n.over.iter().any(|o| o.0 == r.id));
                    let text = egui::RichText::new(show_amount(most));
                    ui.label(if over { text.color(OVER).strong() } else { text });
                }
                ui.horizontal(|ui| {
                    ui.set_min_width(130.0);
                    let key = format!("resource price {}", r.id.0);
                    let good = |t: &str| read_money(&self.project, t).is_some();
                    let shown = show_money(&self.project, r.rate);
                    let (typed, _) = live_box(ui, &key, shown, 70.0, "", good);
                    if let Some(n) = typed.and_then(|t| read_money(&self.project, &t)) {
                        self.change_resource(r.id, "price", |r| r.rate = n);
                    }
                    ui.weak(if r.kind == ResourceKind::Material { "each" } else { "a day" });
                });
                if ui.small_button("Delete").on_hover_text("Also takes it off every task").clicked() {
                    delete = Some(r.id);
                }
                ui.end_row();
            }
        });
        if let Some(id) = delete {
            self.delete_resource(id);
        }
    }

    /// The need for each day, under the same dates as the chart.
    pub fn resource_graph(&mut self, ui: &mut egui::Ui, area: Rect) {
        self.work_out_needs();
        let (Some(canvas), Some(needs)) = (self.view.canvas, &self.needs) else { return };
        let Some(r) = self.project.resources.iter().find(|r| Some(r.id) == self.resource) else { return };
        let area = Rect::from_x_y_ranges(canvas.body.x_range(), area.y_range());
        let painter = ui.painter_at(area);
        let text = ui.visuals().text_color();
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        painter.vline(area.left(), area.y_range(), line);
        let limit = (r.kind != ResourceKind::Material).then_some(r.available);
        let title = match limit {
            Some(n) => format!("{} needed each day. You have {}", r.name, show_amount(n)),
            None => format!("{} used each day", r.name),
        };
        let font = FontId::proportional(12.0);
        painter.text(area.left_top() + egui::vec2(6.0, 2.0), Align2::LEFT_TOP, title, font.clone(), text);

        let days = needs.usage.get(&r.id);
        let most = days.into_iter().flatten().map(|d| *d.1).fold(limit.unwrap_or(0.0), f64::max);
        if most <= 0.0 {
            return;
        }
        let (top, bottom) = (area.top() + 24.0, area.bottom() - 4.0);
        let y = |n: f64| bottom - ((n / most) as f32) * (bottom - top);
        let (from, to) = (canvas.time(area.left()).date(), canvas.time(area.right()).date());
        for (day, n) in days.into_iter().flat_map(|d| d.range(from..=to)) {
            let x = canvas.day_x(*day);
            let gap = if canvas.scale > 6.0 { 1.0 } else { 0.0 };
            let wide = x..=(x + canvas.scale - gap).max(x + 1.0);
            let fits = if needs.over.contains(&(r.id, *day)) { r.available } else { *n };
            painter.rect_filled(Rect::from_x_y_ranges(wide.clone(), y(fits)..=bottom), 0.0, NORMAL);
            if fits < *n {
                painter.rect_filled(Rect::from_x_y_ranges(wide, y(*n)..=y(fits)), 0.0, OVER);
            }
        }
        painter.hline(area.x_range(), bottom, line);
        if let Some(n) = limit {
            painter.hline(area.x_range(), y(n), Stroke::new(1.5, text));
        }

        let response = ui.interact(area, ui.scope_id().with("resource graph"), Sense::hover());
        if let Some(day) = response.hover_pos().map(|p| canvas.time(p.x).date())
            && let Some(n) = days.and_then(|d| d.get(&day))
        {
            let busy = |t: &&Task| {
                let dates = self.result.as_ref().ok().and_then(|s| s.tasks.get(&t.id));
                t.resources.iter().any(|a| a.resource == r.id)
                    && dates.is_some_and(|d| {
                        let on = |a: engine::Time, b: engine::Time| (a.date()..=b.date()).contains(&day);
                        if d.pieces.is_empty() { on(d.start, d.finish) } else { d.pieces.iter().any(|p| on(p.0, p.1)) }
                    })
            };
            let tasks: Vec<&str> = self.project.tasks.iter().filter(busy).map(|t| t.name.as_str()).take(12).collect();
            let text = format!("{}: {}\n{}", day.format(DATE), show_amount(*n), tasks.join("\n"));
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

    fn forget_everyone(p: &mut Project) {
        p.resources.clear();
        p.tasks.iter_mut().for_each(|t| t.resources.clear());
    }

    #[test]
    fn typed_names_and_amounts() {
        let mut p = crate::example();
        forget_everyone(&mut p);
        let read = |p: &Project, t: &str| read_resources(p, t);
        set_resources(&mut p, 0, read(&crate::new_project(), "Joiner x2, Tower crane; Concrete 30.5").unwrap());
        assert_eq!(show_resources(&p, &p.tasks[0]), "Joiner x2, Tower crane, Concrete x30.5");
        let count = p.resources.len();
        let typed = read(&p, "joiner X3").unwrap();
        set_resources(&mut p, 1, typed);
        assert_eq!((p.resources.len(), show_resources(&p, &p.tasks[1])), (count, "Joiner x3".into()));
        // A name that ends in a number is still a name once it is in use.
        p.resources[1].name = "Crane 2".into();
        assert_eq!(read(&p, "Crane 2").unwrap(), [("Crane 2".to_owned(), 1.0)]);
        assert_eq!(read(&p, "Crane 2 x3").unwrap(), [("Crane 2".to_owned(), 3.0)]);
        assert!(read(&p, "Joiner, JOINER x2").unwrap_err().contains("twice"));
        assert!(read(&p, "Joiner x0").unwrap_err().contains("above 0"));
        assert!(read(&p, " , ").unwrap().is_empty());
        for i in 0..2 {
            let text = show_resources(&p, &p.tasks[i]);
            let again = read(&p, &text).unwrap();
            let before = p.clone();
            set_resources(&mut p, i, again);
            assert_eq!(p, before, "reading back what is shown changes nothing");
        }
    }

    #[test]
    fn overloads_are_shown_and_fixed_in_one_step() {
        let dir = TempDir::new("people");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        click(&mut h, "Allocation");
        // Foundations and Garden happen at the same time.
        let app = h.state_mut();
        app.edit(forget_everyone).unwrap();
        app.type_resources(1, "Builder x2, Concrete 10").unwrap();
        app.notice = None;
        app.type_resources(4, "Builder").unwrap();
        assert!(app.notice.is_none(), "Builder is not new any more");
        app.change_resource(ResourceId(2), "kind", |r| r.kind = ResourceKind::Material);
        h.run_steps(3);
        h.get_by_label("Not enough: Builder");
        h.get_by_label("10 in total");
        assert_eq!(h.state().needs.as_ref().unwrap().over.len(), 3);
        let before = h.state().project.clone();
        let garden = h.state().cell_text(4, Col::Start);

        click(&mut h, "Fix overloads");
        assert!(h.state().notice.as_ref().unwrap().starts_with("Delayed 1 task."));
        assert!(h.state().needs.as_ref().unwrap().over.is_empty());
        assert_ne!(h.state().cell_text(4, Col::Start), garden);
        h.state_mut().step_back();
        assert_eq!(h.state().project, before);
        h.run_steps(2);

        // With enough people there is nothing to fix.
        h.state_mut().change_resource(ResourceId(1), "have", |r| r.available = 3.0);
        h.run_steps(3);
        assert!(h.query_by_label_contains("Not enough").is_none());
        h.state_mut().delete_resource(ResourceId(1));
        assert_eq!(h.state().cell_text(1, Col::Who), "Concrete x10");
        assert_eq!(h.state().cell_text(4, Col::Who), "");
        h.run_steps(2);
    }

    #[test]
    fn the_who_column_can_be_typed_in() {
        let dir = TempDir::new("people-typed");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        click(&mut h, "Allocation");
        h.state_mut().edit(forget_everyone).unwrap();
        h.state_mut().select(2, Col::Who);
        h.run_steps(2);
        for c in "Joiner x2".chars() {
            h.event(egui::Event::Text(c.into()));
        }
        h.key_press(egui::Key::Enter);
        h.run_steps(14);
        assert_eq!(h.state().cell_text(2, Col::Who), "Joiner x2");
        assert_eq!(h.state().project.resources[0].available, 2.0);

        // A column that this tab does not have cannot stay selected and be typed in unseen.
        h.state_mut().select(2, Col::Who);
        click(&mut h, "Home");
        assert_eq!(h.state().cell.col, Col::Name);
        click(&mut h, "Allocation");
        click(&mut h, "Add person, machine or material");
        click(&mut h, "Add person, machine or material");
        assert_eq!(h.state().project.resources[2].name, "New one (2)");
    }
}
