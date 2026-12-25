//! What the job costs, when the money is needed, and whether it is going to plan.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;

use crate::resources::work_by_day;
use crate::{
    Baseline, Calendar, Project, Resource, ResourceId, ResourceKind, Schedule, Task, TaskId, Time,
};

pub type Money = BTreeMap<NaiveDate, f64>;

/// The planned cost of every task, in the order of the list.
pub fn task_costs(project: &Project) -> Vec<f64> {
    let resources: HashMap<ResourceId, &Resource> =
        project.resources.iter().map(|r| (r.id, r)).collect();
    // A day's pay is for a full day on the main calendar.
    let day = project.calendar(None).map_or(480, |c| c.day_minutes.max(1)) as f64;
    let cost = |t: &Task| {
        let used = t.resources.iter().filter_map(|a| {
            let r = resources.get(&a.resource)?;
            Some(match r.kind {
                ResourceKind::Material => a.amount * r.rate,
                _ => a.amount * r.rate * t.duration as f64 / day,
            })
        });
        t.cost + used.sum::<f64>()
    };
    project.tasks.iter().map(cost).collect()
}

/// What a task has cost so far. When nobody has said, it is taken from how much is done.
pub fn spent(task: &Task, planned: f64) -> f64 {
    task.spent.unwrap_or(planned * task.progress.percent as f64 / 100.0)
}

/// Spreads an amount evenly over the work between these times.
fn spread(money: &mut Money, calendar: Option<&Calendar>, pieces: &[(Time, Time)], amount: f64) {
    let Some(first) = pieces.first() else { return };
    let days = calendar.map(|c| work_by_day(c, pieces)).unwrap_or_default();
    let all: i64 = days.iter().map(|d| d.1).sum();
    for (day, work) in &days {
        *money.entry(*day).or_default() += amount * *work as f64 / all as f64;
    }
    if days.is_empty() {
        *money.entry(first.0.date()).or_default() += amount; // a milestone
    }
}

/// How much money the plan needs on each day.
pub fn by_day(project: &Project, schedule: &Schedule) -> Money {
    let mut money = Money::new();
    for (task, cost) in project.tasks.iter().zip(task_costs(project)) {
        if let Some(d) = schedule.tasks.get(&task.id).filter(|_| cost != 0.0) {
            let whole = [(d.start, d.finish)];
            let pieces = if d.pieces.is_empty() { &whole[..] } else { &d.pieces };
            spread(&mut money, project.calendar(task.calendar), pieces, cost);
        }
    }
    money
}

/// A baseline's tasks with their calendar, dates and cost.
fn budgets<'a>(
    project: &'a Project,
    baseline: &'a Baseline,
) -> impl Iterator<Item = (Option<&'a Task>, Option<&'a Calendar>, (Time, Time), f64)> {
    let tasks: HashMap<TaskId, &Task> = project.tasks.iter().map(|t| (t.id, t)).collect();
    let costs: HashMap<TaskId, f64> = baseline.costs.iter().copied().collect();
    baseline.tasks.iter().map(move |(id, start, finish)| {
        let task = tasks.get(id).copied();
        let calendar = project.calendar(task.and_then(|t| t.calendar));
        (task, calendar, (*start, *finish), costs.get(id).copied().unwrap_or(0.0))
    })
}

pub fn baseline_by_day(project: &Project, baseline: &Baseline) -> Money {
    let mut money = Money::new();
    for (_, calendar, dates, cost) in budgets(project, baseline).filter(|b| b.3 != 0.0) {
        spread(&mut money, calendar, &[dates], cost);
    }
    money
}

/// Compares what was planned by a date with what has been done and spent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Earned {
    /// The whole job in the baseline.
    pub budget: f64,
    /// The budget of the work that should be done by the date.
    pub planned: f64,
    /// The budget of the work that is done.
    pub earned: f64,
    pub spent: f64,
}

impl Earned {
    /// Below 1 is behind the plan.
    pub fn speed(&self) -> Option<f64> {
        (self.planned > 0.0).then(|| self.earned / self.planned)
    }
    /// Below 1 is over budget.
    pub fn value(&self) -> Option<f64> {
        (self.spent > 0.0).then(|| self.earned / self.spent)
    }
    /// What the whole job will cost if the rest goes like the work so far.
    pub fn forecast(&self) -> Option<f64> {
        self.value().filter(|v| *v > 0.0).map(|v| self.budget / v)
    }
}

pub fn earned(project: &Project, baseline: &Baseline, date: Time) -> Earned {
    let mut e = Earned::default();
    for (task, calendar, (start, finish), cost) in budgets(project, baseline) {
        let work = |to: Time| calendar.map_or(0, |c| c.work_between(start, to.max(start))) as f64;
        let part = match work(finish) {
            _ if finish <= date => 1.0,
            all if all > 0.0 => work(date) / all,
            _ => 0.0,
        };
        e.budget += cost;
        e.planned += cost * part;
        e.earned += cost * task.map_or(0.0, |t| t.progress.percent as f64 / 100.0);
    }
    let costs = task_costs(project);
    e.spent = project.tasks.iter().zip(costs).map(|(t, cost)| spent(t, cost)).sum();
    e
}
