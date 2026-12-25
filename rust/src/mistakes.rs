//! Looks for things in the plan that are probably mistakes.

use std::collections::{HashMap, HashSet};

use eframe::egui;
use engine::resources::{overloads, usage};
use engine::{Constraint, GroupId, Project, Schedule, TaskId, Warning};

use crate::app::App;
use crate::list::Col;
use crate::text::{DATE, explain};

/// Longer than this, a task or a wait is worth a second look.
const LONG: i64 = 44;

#[derive(Debug, PartialEq)]
pub struct Mistake {
    /// What kind it is. The same words for each of its kind.
    pub kind: &'static str,
    pub task: Option<TaskId>,
    pub text: String,
}

/// Every kind, in the order shown, with what to do about it.
const KINDS: [(&str, &str); 11] = [
    ("Finishes too late", "The whole job misses the date it must finish by."),
    ("Misses its deadline", "It finishes after the deadline you gave it."),
    ("Impossible date", "Other tasks make its fixed date impossible. Change the date or the links."),
    ("Locked to a day off", "Nobody works then. Pick a working day."),
    ("Not enough people or machines", "Press Fix overloads in the Allocation tab, or say you have more."),
    ("Progress from the future", "It is marked as worked on after the progress date."),
    ("Not joined to anything", "If other work is late, this will not move. Say what it comes after."),
    ("Nothing waits for it", "If it is late, nothing will warn you. Link it to a later task or a milestone."),
    ("Locked dates", "Locked tasks do not move when the work before them is late."),
    ("Very long", "Hard to keep track of. Try cutting it into smaller tasks."),
    ("Same name twice", "Two tasks in the same group are easy to mix up."),
];

pub fn find(project: &Project, schedule: &Schedule) -> Vec<Mistake> {
    let mut found = vec![];
    let mut add = |kind: usize, task: Option<TaskId>, text: String| {
        found.push((kind, Mistake { kind: KINDS[kind].0, task, text }));
    };
    let names: HashMap<TaskId, &str> = project.tasks.iter().map(|t| (t.id, t.name.as_str())).collect();
    for warning in &schedule.warnings {
        let (kind, id) = match warning {
            Warning::RequiredFinishMissed => {
                add(0, None, format!("The job finishes {}", schedule.finish.format(DATE)));
                continue;
            }
            Warning::DeadlineMissed(id) => (1, id),
            Warning::ConstraintBroken(id) => (2, id),
            Warning::LockedOutsideWork(id) => (3, id),
        };
        add(kind, Some(*id), names.get(id).copied().unwrap_or_default().into());
    }

    let mut over: HashMap<_, Vec<_>> = HashMap::new();
    for (resource, day) in overloads(project, &usage(project, schedule)) {
        over.entry(resource).or_default().push(day);
    }
    for r in &project.resources {
        if let Some(days) = over.get(&r.id) {
            let count = if days.len() == 1 { "1 day".into() } else { format!("{} days", days.len()) };
            add(4, None, format!("{}: {count}, first on {}", r.name, days[0].format(DATE)));
        }
    }

    let from: HashSet<TaskId> = project.links.iter().map(|l| l.from).collect();
    let to: HashSet<TaskId> = project.links.iter().map(|l| l.to).collect();
    let mut seen: HashSet<(Option<GroupId>, String)> = HashSet::new();
    for t in &project.tasks {
        let Some(dates) = schedule.tasks.get(&t.id) else { continue };
        let name = || t.name.clone();
        let latest = t.progress.finished.or(t.progress.started);
        if let (Some(latest), Some(now)) = (latest, project.progress_date)
            && latest > now
        {
            add(5, Some(t.id), format!("{}: {}", t.name, latest.format(DATE)));
        }
        let alone = project.tasks.len() > 1 && !from.contains(&t.id) && !to.contains(&t.id);
        if alone {
            add(6, Some(t.id), name());
        } else if !from.contains(&t.id) && dates.finish < schedule.finish {
            add(7, Some(t.id), name());
        }
        if matches!(t.constraint, Constraint::MustStart(_) | Constraint::MustFinish(_)) {
            add(8, Some(t.id), name());
        }
        let day = project.calendar(t.calendar).map_or(480, |c| c.day_minutes.max(1)) as i64;
        if t.duration as i64 > LONG * day {
            add(9, Some(t.id), format!("{}: {} days", t.name, t.duration as i64 / day));
        }
        if !seen.insert((t.group, t.name.trim().to_lowercase())) {
            add(10, Some(t.id), name());
        }
    }
    found.sort_by_key(|(kind, _)| *kind);
    found.into_iter().map(|(_, m)| m).collect()
}

impl App {
    /// Shows a task even if it is filtered out or in a closed group.
    pub fn go_to(&mut self, id: TaskId) {
        self.finish_edit();
        self.keep.insert(id);
        let line = self.project.lines().iter().position(|l| l.item == engine::Item::Task(id));
        if let Some(line) = line {
            self.select_line(line, 1);
            self.cell.col = Col::Name;
        }
        if let Some(start) = self.dates_of(self.cell.row).map(|d| d.start) {
            self.show_time(start);
        }
    }

    pub fn mistakes_window(&mut self, ctx: &egui::Context) {
        if !self.mistakes_open {
            return;
        }
        if self.mistakes.is_none()
            && let Ok(schedule) = &self.result
        {
            self.mistakes = Some(find(&self.project, schedule));
        }
        let (mut open, mut go) = (true, None);
        let window = egui::Window::new("Possible mistakes").open(&mut open);
        window.default_size([380.0, 360.0]).default_pos([480.0, 130.0]).show(ctx, |ui| {
            let found = match (&self.result, &self.mistakes) {
                (Err(e), _) => return drop(ui.label(explain(e, &self.project))),
                (_, Some(found)) if !found.is_empty() => found,
                _ => return drop(ui.label("Nothing found. Well done!")),
            };
            ui.weak("Click one to go to it. Not everything here is wrong, but it is worth a look.");
            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                for (kind, advice) in KINDS {
                    let these: Vec<&Mistake> = found.iter().filter(|m| m.kind == kind).collect();
                    if these.is_empty() {
                        continue;
                    }
                    ui.add_space(6.0);
                    ui.strong(format!("{kind} ({})", these.len()));
                    ui.weak(advice);
                    for m in these.iter().take(100) {
                        match m.task {
                            Some(id) if ui.link(&m.text).clicked() => go = Some(id),
                            Some(_) => {}
                            None => drop(ui.label(&m.text)),
                        }
                    }
                    if these.len() > 100 {
                        ui.weak(format!("and {} more", these.len() - 100));
                    }
                }
            });
        });
        self.mistakes_open = open;
        if let Some(id) = go {
            self.go_to(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;
    use engine::Progress;

    use super::*;
    use crate::app::tests::{click, menu, start};
    use crate::files::tests::TempDir;

    fn kinds(p: &Project) -> Vec<(&'static str, u64)> {
        let found = find(p, &engine::schedule(p).unwrap());
        found.iter().map(|m| (m.kind, m.task.map_or(0, |t| t.0))).collect()
    }

    #[test]
    fn each_kind_is_found_and_a_good_plan_has_none() {
        let mut good = crate::example();
        good.resources[0].available = 3.0; // enough builders
        assert_eq!(kinds(&good), []);

        let check = |kind: usize, task: u64, change: &dyn Fn(&mut Project)| {
            let mut p = good.clone();
            change(&mut p);
            let found = kinds(&p);
            assert!(found.contains(&(KINDS[kind].0, task)), "{}: {found:?}", KINDS[kind].0);
        };
        let start = good.start;
        let later = |days: i64| start + chrono::TimeDelta::days(days);
        check(0, 0, &|p| p.required_finish = Some(later(3)));
        check(1, 3, &|p| p.tasks[2].deadline = Some(later(3)));
        check(2, 3, &|p| p.tasks[2].constraint = Constraint::MustStart(start));
        check(3, 1, &|p| p.tasks[0].constraint = Constraint::MustStart(later(5)));
        check(4, 0, &|p| p.resources[0].available = 1.0);
        check(5, 1, &|p| {
            p.progress_date = Some(start);
            p.tasks[0].progress = Progress { percent: 100, started: Some(start), finished: Some(later(1)) };
        });
        check(6, 7, &|p| p.tasks.push(crate::list::new_task(p, "Alone")));
        check(7, 5, &|p| p.links.retain(|l| l.from != TaskId(5)));
        check(8, 1, &|p| p.tasks[0].constraint = Constraint::MustStart(start));
        check(9, 2, &|p| p.tasks[1].duration = 45 * 480);
        check(10, 4, &|p| p.tasks[3].name = "frame ".into());
    }

    #[test]
    fn clicking_a_mistake_goes_to_the_task() {
        let dir = TempDir::new("mistakes");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        let app = h.state_mut();
        app.edit(|p| p.links.retain(|l| l.from != TaskId(5))).unwrap();
        app.settings.find = "Roof".into();
        app.refresh_rows();
        click(&mut h, "Find mistakes");
        h.get_by_label("Not enough people or machines (1)");
        click(&mut h, "Garden");
        let app = h.state();
        assert_eq!(app.cell_text(app.cell.row, Col::Name), "Garden");
        // Fixing it takes it off the list.
        h.state_mut().step_back();
        h.run_steps(3);
        assert!(h.query_by_label("Nothing waits for it (1)").is_none());
    }
}
