//! What has really happened, and baselines to compare with.

use chrono::{NaiveDate, NaiveTime};
use eframe::egui;
use engine::{Baseline, Progress, Task, TaskId, Time};

use crate::app::App;
use crate::money::read_money;

/// How much of the work in these tasks is done.
pub fn percent_of(tasks: &[Task]) -> u8 {
    let all: u64 = tasks.iter().map(|t| t.duration as u64).sum();
    let done: u64 = tasks.iter().map(|t| t.duration as u64 * t.progress.percent as u64).sum();
    done.checked_div(all).unwrap_or(0) as u8
}

impl App {
    /// Sets how much is done. The dates it started and finished are filled in from the plan
    /// if they are not known, but never after the progress date.
    pub fn set_done(&mut self, row: usize, percent: u8) -> Result<(), String> {
        let (Some(place), Some(dates)) = (self.task_on(row), self.dates_of(row)) else {
            return Ok(());
        };
        let not_later = |t: Time| self.project.progress_date.map_or(t, |date| t.min(date));
        let old = self.project.tasks[place].progress;
        let started = old.started.unwrap_or(not_later(dates.start));
        let progress = match percent {
            0 => Progress::default(),
            100 => {
                let finished = old.finished.unwrap_or(not_later(dates.finish)).max(started);
                Progress { percent, started: Some(started), finished: Some(finished) }
            }
            _ => Progress { percent, started: Some(started), finished: None },
        };
        self.edit(|p| p.tasks[place].progress = progress)
    }

    pub fn set_actual(&mut self, row: usize, finish: bool, date: Option<NaiveDate>) -> Result<(), String> {
        let Some(place) = self.task_on(row) else { return Ok(()) };
        let task = &self.project.tasks[place];
        // The hours come from the calendar: the first of the day, or the last.
        let on = |d: NaiveDate| {
            let shifts = self.project.calendar(task.calendar).map_or(&[][..], |c| c.shifts_on(d));
            let minute = if finish { shifts.last().map(|s| s.end) } else { shifts.first().map(|s| s.start) };
            let midday = NaiveTime::from_hms_opt(12, 0, 0).unwrap_or_default();
            match minute {
                Some(m) => d.and_time(NaiveTime::MIN) + chrono::TimeDelta::minutes(m as i64),
                None => d.and_time(midday),
            }
        };
        let mut progress = task.progress;
        let time = date.map(on);
        if finish {
            progress.finished = time;
            if time.is_some() {
                progress.percent = 100;
                // A task cannot finish before it starts, so a planned start gives way.
                let planned = self.dates_of(row).map(|d| d.start);
                let first = progress.started.or(planned.zip(time).map(|(a, b)| a.min(b)));
                progress.started = first;
            } else if progress.percent == 100 {
                progress.percent = 99;
            }
        } else {
            progress.started = time;
            if time.is_none() {
                progress = Progress::default();
            }
        }
        if progress.started.zip(progress.finished).is_some_and(|(a, b)| a > b) {
            return Err("It cannot finish before it starts".into());
        }
        self.edit(|p| p.tasks[place].progress = progress)
    }

    pub fn type_cost(&mut self, place: usize, text: &str) -> Result<(), String> {
        let typed = if text.is_empty() { Some(0.0) } else { read_money(&self.project, text) };
        let cost = typed.ok_or("Type an amount like 1200 or 99.50")?;
        self.edit(|p| p.tasks[place].cost = cost)
    }

    pub fn type_spent(&mut self, place: usize, text: &str) -> Result<(), String> {
        let spent = read_money(&self.project, text);
        if spent.is_none() && !text.is_empty() {
            return Err("Type an amount like 1200 or 99.50".into());
        }
        self.edit(|p| p.tasks[place].spent = spent)
    }

    /// The task's start and finish in the baseline being compared with.
    pub fn baseline_dates(&self, id: TaskId) -> Option<(Time, Time)> {
        self.baseline.get(&id).copied()
    }

    /// Looks up the chosen baseline once, rather than for every bar.
    pub fn refresh_baseline(&mut self) {
        let name = self.settings.baseline.as_ref();
        let chosen = self.project.baselines.iter().find(|b| Some(&b.name) == name);
        self.baseline_shown = name.cloned();
        self.cash = None;
        self.baseline = chosen
            .map(|b| b.tasks.iter().map(|(id, start, finish)| (*id, (*start, *finish))).collect())
            .unwrap_or_default();
    }

    /// Remembers today's dates under a name, replacing a baseline that has the same one.
    pub fn save_baseline(&mut self, name: String) {
        let Ok(schedule) = &self.result else { return };
        let tasks = &self.project.tasks;
        let costs = tasks.iter().map(|t| t.id).zip(self.costs.iter().copied()).collect();
        let tasks = tasks
            .iter()
            .filter_map(|t| schedule.tasks.get(&t.id).map(|d| (t.id, d.start, d.finish)))
            .collect();
        self.try_edit(|p| {
            p.baselines.retain(|b| b.name != name);
            p.baselines.push(Baseline { name: name.clone(), tasks, costs });
        });
        self.settings.baseline = Some(name);
    }

    pub fn baselines(&mut self, ui: &mut egui::Ui) {
        ui.heading("Baselines");
        ui.label("A baseline is a photo of the plan. Take one before work starts, to see later what has slipped.");
        ui.add_space(6.0);
        let mut remove = None;
        for (i, b) in self.project.baselines.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("{} ({} tasks)", b.name, b.tasks.len()));
                if ui.small_button("Delete baseline").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.try_edit(|p| drop(p.baselines.remove(i)));
        }
        ui.horizontal(|ui| {
            let name = egui::TextEdit::singleline(&mut self.baseline_name).desired_width(200.0);
            ui.add(name.hint_text("Name, like Agreed plan"));
            let name = self.baseline_name.trim().to_owned();
            let ready = !name.is_empty() && self.result.is_ok() && !self.project.tasks.is_empty();
            if ui.add_enabled(ready, egui::Button::new("Save baseline")).clicked() {
                self.save_baseline(name);
                self.baseline_name.clear();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;

    use super::*;
    use crate::app::tests::{menu, start};
    use crate::files::tests::TempDir;
    use crate::list::Col;

    fn house(dir: &TempDir) -> Harness<'static, App> {
        let mut h = start(dir);
        menu(&mut h, "Open example");
        h
    }

    #[test]
    fn reporting_progress_moves_the_rest_and_shows_the_slip() {
        let dir = TempDir::new("progress");
        let mut h = house(&dir);
        let app = h.state_mut();
        let monday = app.project.start.date();
        let day = |n: u64| (monday + chrono::Days::new(n)).and_time(NaiveTime::MIN);
        app.save_baseline("Agreed plan".into());
        app.refresh_baseline();
        let first = app.result.as_ref().unwrap().finish;

        app.set_done(0, 100).unwrap(); // took the two days it should
        app.set_done(1, 40).unwrap();
        assert_eq!(app.result.as_ref().unwrap().finish, first, "on plan so far");
        assert_eq!(app.cell_text(1, Col::Started), app.cell_text(1, Col::Start));

        // Two of five days are done, but it is already the next Wednesday.
        app.edit(|p| p.progress_date = Some(day(9))).unwrap();
        assert_eq!(app.cell_text(1, Col::Slip), "3d");
        assert_eq!(app.cell_text(5, Col::Slip), "3d");
        assert_eq!(app.cell_text(0, Col::Slip), "0d");
        assert_eq!(app.cell_text(4, Col::Start), app.project.progress_date.unwrap().format("%d/%m/%Y").to_string());

        app.set_done(1, 0).unwrap();
        assert!(app.project.tasks[1].progress.is_none());
        h.run_steps(3);
    }

    #[test]
    fn typed_actual_dates() {
        let dir = TempDir::new("actual");
        let mut h = house(&dir);
        let app = h.state_mut();
        let monday = app.project.start.date();
        let day = |n: u64| Some(monday + chrono::Days::new(n));
        app.set_actual(0, false, day(1)).unwrap();
        assert_eq!(app.cell_text(0, Col::Done), "0%");
        assert!(app.set_actual(0, true, day(0)).unwrap_err().contains("before it starts"));
        app.set_actual(0, true, day(3)).unwrap();
        assert_eq!(app.cell_text(0, Col::Done), "100%");
        assert_eq!(app.cell_text(1, Col::Start), day(4).unwrap().format("%d/%m/%Y").to_string());
        app.set_actual(0, true, None).unwrap();
        assert_eq!(app.cell_text(0, Col::Done), "99%", "no longer finished");
        app.set_actual(0, false, None).unwrap();
        assert!(app.project.tasks[0].progress.is_none());
        // Finished without a start: the planned start is used.
        app.set_actual(4, true, day(5)).unwrap(); // a Saturday
        assert_eq!(app.cell_text(4, Col::Started), day(2).unwrap().format("%d/%m/%Y").to_string());

        app.select(1, Col::Name);
        app.anchor = 4;
        app.new_group();
        app.finish_edit();
        assert_eq!(app.cell_text(1, Col::Done), "20%", "3 days of 15");
    }

    #[test]
    fn deleted_tasks_in_a_baseline_keep_their_number() {
        let dir = TempDir::new("baseline");
        let mut h = house(&dir);
        let app = h.state_mut();
        app.save_baseline("Before".into());
        app.select(5, Col::Name);
        app.delete_task();
        app.edit(|p| p.tasks.push(crate::list::new_task(p, "New"))).unwrap();
        assert_eq!(app.project.tasks[5].id, TaskId(7));
        app.refresh_baseline();
        assert_eq!(app.cell_text(5, Col::Slip), "", "it was not in the baseline");
        app.save_baseline("Before".into());
        assert_eq!(app.project.baselines.len(), 1, "the same name replaces it");
    }
}
