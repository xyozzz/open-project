//! The Project screen: the job's name and dates, and when people work.

use chrono::NaiveDate;
use eframe::egui::{self, Color32};
use engine::{Calendar, CalendarId, Exception, Project, Shift, Warning};

use crate::app::App;
use crate::text::{DATE, explain, read_date};

const DAYS: [&str; 7] =
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// A text box that hands back each valid change as it is typed. While it has the keyboard
/// it keeps exactly what was typed; afterwards it shows `current` again.
pub fn live_box(
    ui: &mut egui::Ui,
    key: &str,
    current: String,
    width: f32,
    hint: &str,
    valid: impl Fn(&str) -> bool,
) -> (Option<String>, egui::Response) {
    let id = egui::Id::unique(("live box", key));
    let focused = ui.memory(|m| m.has_focus(id));
    let kept = if focused { ui.data(|d| d.get_temp::<String>(id)) } else { None };
    let mut text = kept.unwrap_or(current);
    let good = valid(&text);
    let mut edit =
        egui::TextEdit::singleline(&mut text).id(id).desired_width(width).hint_text(hint);
    if !good {
        edit = edit.text_color(Color32::RED);
    }
    let response = ui.add(edit);
    ui.data_mut(|d| d.insert_temp(id, text.clone()));
    let changed = response.changed() && valid(&text);
    (changed.then_some(text), response)
}

fn read_time(text: &str) -> Option<u16> {
    let (hours, minutes) = text.trim().split_once(':').unwrap_or((text.trim(), "0"));
    let digits = |t: &str| !t.is_empty() && t.len() <= 2 && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(hours) || !digits(minutes) {
        return None;
    }
    let (hours, minutes): (u16, u16) = (hours.parse().ok()?, minutes.parse().ok()?);
    let time = hours * 60 + minutes;
    (minutes < 60 && time <= 1440).then_some(time)
}

/// Reads "08:00-12:00, 13:00-17:00" or "8-17". Blank is a day off.
fn read_shifts(text: &str) -> Option<Vec<Shift>> {
    let mut shifts: Vec<Shift> = vec![];
    for part in text.split(',').filter(|p| !p.trim().is_empty()) {
        let (start, end) = part.split_once(['-', '–'])?;
        let shift = Shift { start: read_time(start)?, end: read_time(end)? };
        if shift.end <= shift.start || shifts.last().is_some_and(|s| s.end > shift.start) {
            return None;
        }
        shifts.push(shift);
    }
    Some(shifts)
}

fn show_shifts(shifts: &[Shift]) -> String {
    let time = |t: u16| format!("{:02}:{:02}", t / 60, t % 60);
    let parts: Vec<String> =
        shifts.iter().map(|s| format!("{}-{}", time(s.start), time(s.end))).collect();
    parts.join(", ")
}

fn read_hours(text: &str) -> Option<u32> {
    let hours: f64 = text.trim().parse().ok()?;
    (0.25..=24.0).contains(&hours).then_some((hours * 60.0).round() as u32)
}

fn calendar_mut(project: &mut Project, id: CalendarId) -> Option<&mut Calendar> {
    project.calendars.iter_mut().find(|(i, _)| *i == id).map(|(_, c)| c)
}

impl App {
    pub fn details(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.heading("Project details");
            ui.add_space(8.0);
            self.main_details(ui);
            ui.add_space(20.0);
            ui.heading("Working time");
            ui.label("When people work. Tasks only move forward during these hours.");
            ui.add_space(8.0);
            self.calendars(ui);
            ui.add_space(20.0);
            self.baselines(ui);
        });
    }

    fn main_details(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("details").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            let label = ui.label("Name");
            let mut name = self.project.name.clone();
            if ui.text_edit_singleline(&mut name).labelled_by(label.id).changed() {
                self.edit_typing("name", |p| p.name = name);
            }
            ui.end_row();

            let label = ui.label("Start date");
            ui.horizontal(|ui| {
                let date = read_date(&self.start_text);
                let mut edit = egui::TextEdit::singleline(&mut self.start_text).desired_width(90.0);
                let used = date == Some(self.project.start.date());
                if !used {
                    edit = edit.text_color(Color32::RED);
                }
                if ui.add(edit).labelled_by(label.id).changed()
                    && let Some(date) = read_date(&self.start_text)
                    && date != self.project.start.date()
                {
                    let typed = self.start_text.clone();
                    self.edit_typing("start", |p| p.start = date.and_time(p.start.time()));
                    self.start_text = typed; // not tidied up halfway through typing
                }
                if date.is_none() {
                    ui.colored_label(Color32::RED, "Use day/month/year, like 25/12/2026");
                } else if !used {
                    ui.colored_label(Color32::RED, "Not used, see the message below");
                }
            });
            ui.end_row();

            let label = ui.label("Must finish by");
            ui.horizontal(|ui| {
                let now = self.project.required_finish;
                let shown = now.map(|t| t.format(DATE).to_string()).unwrap_or_default();
                let fine = |t: &str| t.trim().is_empty() || read_date(t).is_some();
                let (typed, response) = live_box(ui, "must finish", shown, 90.0, "no limit", fine);
                response.labelled_by(label.id);
                if let Some(text) = typed {
                    let end = read_date(&text).and_then(|d| d.and_hms_opt(23, 59, 0));
                    self.edit_typing("must finish", |p| p.required_finish = end);
                }
                if self.is_late() {
                    ui.colored_label(Color32::RED, "The job finishes later than this");
                }
            });
            ui.end_row();

            let label = ui.label("Progress date");
            ui.horizontal(|ui| {
                let shown = self.project.progress_date.map(|t| t.format(DATE).to_string());
                let fine = |t: &str| t.trim().is_empty() || read_date(t).is_some();
                let shown = shown.unwrap_or_default();
                let (typed, response) = live_box(ui, "progress date", shown, 90.0, "not used", fine);
                response.labelled_by(label.id);
                if let Some(text) = typed {
                    let time = read_date(&text).map(|d| d.and_time(chrono::NaiveTime::MIN));
                    self.edit_typing("progress date", |p| p.progress_date = time);
                }
                if ui.button("Today").clicked() {
                    let today = chrono::Local::now().date_naive().and_time(chrono::NaiveTime::MIN);
                    self.try_edit(|p| p.progress_date = Some(today));
                }
                ui.weak("The morning you are reporting on. Work that is not done moves to after it");
            });
            ui.end_row();

            let label = ui.label("Money is in");
            ui.horizontal(|ui| {
                let short = |t: &str| t.chars().count() <= 5 && !t.chars().any(|c| c.is_ascii_digit());
                let shown = self.project.currency.clone();
                let (typed, response) = live_box(ui, "currency", shown, 40.0, "", short);
                response.labelled_by(label.id);
                if let Some(text) = typed {
                    self.edit_typing("currency", |p| p.currency = text);
                }
                ui.weak("Written in front of amounts, like £, $ or €");
            });
            ui.end_row();

            ui.label("Tasks");
            ui.label(self.project.tasks.len().to_string());
            ui.end_row();

            ui.label("Finish date");
            match &self.result {
                Ok(_) if self.project.tasks.is_empty() => ui.label("No tasks yet"),
                Ok(s) => ui.label(s.finish.format(DATE).to_string()),
                Err(e) => ui.colored_label(Color32::RED, explain(e, &self.project)),
            };
            ui.end_row();
        });
    }

    pub fn is_late(&self) -> bool {
        self.result.as_ref().is_ok_and(|s| s.warnings.contains(&Warning::RequiredFinishMissed))
    }

    fn calendars(&mut self, ui: &mut egui::Ui) {
        if self.project.calendar(Some(self.calendar)).is_none() {
            self.calendar = self.project.default_calendar;
        }
        ui.horizontal_wrapped(|ui| {
            for (id, c) in &self.project.calendars {
                let main = if *id == self.project.default_calendar { " (main)" } else { "" };
                ui.selectable_value(&mut self.calendar, *id, format!("{}{main}", c.name));
            }
            if ui.button("Add calendar").on_hover_text("Starts as a copy of this one").clicked() {
                self.add_calendar();
            }
        });
        let id = self.calendar;
        let Some(calendar) = self.project.calendar(Some(id)).cloned() else { return };
        ui.horizontal(|ui| {
            let main = id == self.project.default_calendar;
            if ui.add_enabled(!main, egui::Button::new("Make this the main one")).clicked() {
                self.try_edit(|p| p.default_calendar = id);
            }
            let used = main || self.calendar_is_used(id);
            let delete = ui.add_enabled(!used, egui::Button::new("Delete calendar"));
            if delete.on_disabled_hover_text("It is the main one, or a task uses it").clicked() {
                self.try_edit(|p| p.calendars.retain(|(i, _)| *i != id));
            }
        });
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| self.calendar_hours(ui, id, &calendar));
            ui.add_space(32.0);
            ui.vertical(|ui| self.holidays(ui, id, &calendar));
        });
    }

    fn calendar_hours(&mut self, ui: &mut egui::Ui, id: CalendarId, calendar: &Calendar) {
        let key = |what: &str| format!("calendar {} {what}", id.0);
        egui::Grid::new("calendar").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            let label = ui.label("Calendar name");
            let named = |t: &str| !t.trim().is_empty();
            let (typed, r) = live_box(ui, &key("name"), calendar.name.clone(), 200.0, "", named);
            r.labelled_by(label.id);
            if let Some(name) = typed {
                self.edit_calendar(id, &key("name"), |c| c.name = name.trim().into());
            }
            ui.end_row();
            for (day, name) in DAYS.iter().enumerate() {
                let label = ui.label(*name);
                let shown = show_shifts(&calendar.week[day]);
                let fine = |t: &str| read_shifts(t).is_some();
                let (typed, r) = live_box(ui, &key(name), shown, 200.0, "day off", fine);
                r.labelled_by(label.id).on_hover_text("Like 08:00-12:00, 13:00-17:00. Blank is a day off");
                if let Some(shifts) = typed.and_then(|t| read_shifts(&t)) {
                    self.edit_calendar(id, &key(name), |c| c.week[day] = shifts);
                }
                ui.end_row();
            }
            let label = ui.label("Hours in \"1 day\"");
            let shown = (calendar.day_minutes as f64 / 60.0).to_string();
            let fine = |t: &str| read_hours(t).is_some();
            let (typed, r) = live_box(ui, &key("hours"), shown, 50.0, "8", fine);
            r.labelled_by(label.id).on_hover_text("How much work typing 1d means");
            if let Some(minutes) = typed.and_then(|t| read_hours(&t)) {
                self.edit_calendar(id, &key("hours"), |c| c.day_minutes = minutes);
            }
            ui.end_row();
        });
    }

    fn holidays(&mut self, ui: &mut egui::Ui, id: CalendarId, calendar: &Calendar) {
        ui.strong("Holidays and special days");
        let mut remove = None;
        egui::Grid::new("holidays").num_columns(3).spacing([16.0, 6.0]).show(ui, |ui| {
            for (i, e) in calendar.exceptions.iter().enumerate() {
                let (from, to) = (e.from.format(DATE).to_string(), e.to.format(DATE).to_string());
                ui.label(if e.from == e.to { from } else { format!("{from} to {to}") });
                ui.label(if e.shifts.is_empty() { "Off".into() } else { show_shifts(&e.shifts) });
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            self.edit_calendar(id, "", |c| drop(c.exceptions.remove(i)));
        }
        ui.horizontal(|ui| {
            let [from, to, hours] = &mut self.holiday;
            for (text, hint, width) in
                [(from, "first day", 90.0), (to, "last day", 90.0), (hours, "hours, or blank for off", 170.0)]
            {
                ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(width));
            }
            let new = self.typed_holiday();
            if ui.add_enabled(new.is_some(), egui::Button::new("Add holiday")).clicked()
                && let Some(new) = new
            {
                self.edit_calendar(id, "", |c| c.exceptions.push(new));
                self.holiday = Default::default();
            }
        });
    }

    /// One day if the last day is left blank.
    fn typed_holiday(&self) -> Option<Exception> {
        let [from, to, hours] = &self.holiday;
        let from: NaiveDate = read_date(from)?;
        let to = if to.trim().is_empty() { from } else { read_date(to)? };
        (from <= to).then_some(Exception { from, to, shifts: read_shifts(hours)? })
    }

    fn calendar_is_used(&self, id: CalendarId) -> bool {
        self.project.tasks.iter().any(|t| t.calendar == Some(id))
            || self.project.links.iter().any(|l| l.lag_on == engine::LagOn::Calendar(id))
    }

    fn add_calendar(&mut self) {
        let last = self.project.calendars.iter().map(|(id, _)| id.0).max().unwrap_or(0);
        let id = CalendarId(last + 1);
        let mut copy =
            self.project.calendar(Some(self.calendar)).cloned().unwrap_or_else(Calendar::standard);
        copy.name = format!("Calendar {}", id.0);
        self.try_edit(|p| p.calendars.push((id, copy)));
        self.calendar = id;
    }

    fn edit_calendar(&mut self, id: CalendarId, typing: &str, change: impl FnOnce(&mut Calendar)) {
        let change = |p: &mut Project| {
            if let Some(c) = calendar_mut(p, id) {
                change(c);
            }
        };
        if typing.is_empty() { self.try_edit(change) } else { self.edit_typing(typing, change) }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::{Harness, kittest::Queryable};

    use super::*;
    use crate::app::tests::{click, menu, start};
    use crate::files::tests::TempDir;

    #[test]
    fn working_hours_text() {
        let s = |start, end| Shift { start, end };
        for (text, shifts) in [
            ("", vec![]),
            ("8-17", vec![s(480, 1020)]),
            (" 08:00-12:00 ,13:00 - 17:30", vec![s(480, 720), s(780, 1050)]),
            ("0-24", vec![s(0, 1440)]),
        ] {
            assert_eq!(read_shifts(text), Some(shifts.clone()), "{text}");
            assert_eq!(read_shifts(&show_shifts(&shifts)), Some(shifts));
        }
        for bad in ["8", "17-8", "8-8", "8-25", "8:60-9", "8-12, 11-13", "a-b", "-", "8-+9", "é-9"] {
            assert_eq!(read_shifts(bad), None, "{bad}");
        }
    }

    fn type_over(h: &mut Harness<App>, label: &str, text: &str) {
        h.get_by_label(label).focus();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.key_press(egui::Key::Backspace);
        h.run_steps(2);
        for c in text.chars() {
            h.event(egui::Event::Text(c.into()));
        }
        h.run_steps(text.len() + 2);
    }

    #[test]
    fn hours_and_holidays_change_the_dates() {
        let dir = TempDir::new("calendars");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        click(&mut h, "Project");
        let finish = |h: &Harness<App>| h.state().result.as_ref().unwrap().finish;
        let first = finish(&h);

        type_over(&mut h, "Saturday", "8-12, 13-17");
        assert_eq!(h.state().project.calendars[0].1.week[5].len(), 2);
        assert!(finish(&h) < first);
        type_over(&mut h, "Saturday", "nonsense");
        assert_eq!(h.state().undo.len(), 1, "typing in one box is one step to undo");
        type_over(&mut h, "Saturday", "");
        assert_eq!(finish(&h), first);

        let monday = h.state().project.start.date();
        h.state_mut().holiday[0] = monday.format(DATE).to_string();
        h.run_steps(2);
        click(&mut h, "Add holiday");
        assert_eq!(h.state().project.calendars[0].1.exceptions.len(), 1);
        assert!(finish(&h) > first);
        click(&mut h, "Remove");
        assert_eq!(finish(&h), first);

        // Turning every day off is refused, as nothing could ever be done.
        for day in &DAYS[..4] {
            type_over(&mut h, day, "");
        }
        type_over(&mut h, "Friday", "");
        assert!(h.state().result.is_ok());
        assert!(h.state().notice.as_ref().unwrap().contains("no working time"));

        type_over(&mut h, "Must finish by", &monday.format(DATE).to_string());
        assert!(h.state().is_late());
        h.get_by_label_contains("finishes later");
    }

    #[test]
    fn calendars_can_be_added_and_only_unused_ones_deleted() {
        let dir = TempDir::new("calendars-add");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        click(&mut h, "Project");
        click(&mut h, "Add calendar");
        let id = h.state().calendar;
        assert_eq!(h.state().project.calendars.len(), 2);
        h.state_mut().edit(|p| p.tasks[0].calendar = Some(id)).unwrap();
        h.run_steps(2);
        click(&mut h, "Delete calendar");
        assert_eq!(h.state().project.calendars.len(), 2, "a task uses it");
        h.state_mut().edit(|p| p.tasks[0].calendar = None).unwrap();
        h.run_steps(2);
        click(&mut h, "Delete calendar");
        assert_eq!(h.state().project.calendars.len(), 1);
    }
}
