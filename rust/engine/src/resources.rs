//! Who and what is needed each day, and delaying tasks when there is not enough.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{Days, NaiveDate, NaiveTime};

use crate::{
    Constraint, Error, Project, ResourceId, ResourceKind, Schedule, Task, TaskId, Time, schedule,
};

/// How much of each resource is needed on each day.
pub type Usage = HashMap<ResourceId, BTreeMap<NaiveDate, f64>>;

/// Tiny rounding differences are not an overload.
const SPARE: f64 = 1e-6;

/// The working minutes of a task on each day.
fn work_by_day(project: &Project, schedule: &Schedule, task: &Task) -> Vec<(NaiveDate, i64)> {
    let (Some(dates), Some(calendar)) =
        (schedule.tasks.get(&task.id), project.calendar(task.calendar))
    else {
        return vec![];
    };
    let whole = [(dates.start, dates.finish)];
    let pieces = if dates.pieces.is_empty() { &whole[..] } else { &dates.pieces };
    let mut days = vec![];
    for (from, to) in pieces {
        let mut day = from.date();
        while day <= to.date() {
            let Some(next) = day.succ_opt() else { break };
            let midnight = |d: NaiveDate| d.and_time(NaiveTime::MIN);
            let work = calendar.work_between(*from.max(&midnight(day)), *to.min(&midnight(next)));
            if work > 0 {
                days.push((day, work));
            }
            day = next;
        }
    }
    days
}

/// What one task needs each day. People and machines are counted as full days on the main
/// calendar, so two who each do half a day make one. Materials are spread over the work.
fn needs(project: &Project, schedule: &Schedule, task: &Task) -> Vec<(ResourceId, NaiveDate, f64)> {
    if task.resources.is_empty() {
        return vec![];
    }
    let day_minutes = project.calendar(None).map_or(480, |c| c.day_minutes.max(1)) as f64;
    let days = work_by_day(project, schedule, task);
    let total: i64 = days.iter().map(|d| d.1).sum();
    let mut needs = vec![];
    for a in &task.resources {
        let Some(resource) = project.resources.iter().find(|r| r.id == a.resource) else { continue };
        for (day, work) in &days {
            let share = match resource.kind {
                ResourceKind::Material => *work as f64 / total as f64,
                _ => *work as f64 / day_minutes,
            };
            needs.push((a.resource, *day, a.amount * share));
        }
        if days.is_empty()
            && resource.kind == ResourceKind::Material
            && let Some(d) = schedule.tasks.get(&task.id)
        {
            needs.push((a.resource, d.start.date(), a.amount)); // delivered at a milestone
        }
    }
    needs
}

pub fn usage(project: &Project, schedule: &Schedule) -> Usage {
    let mut usage = Usage::new();
    for task in &project.tasks {
        for (resource, day, amount) in needs(project, schedule, task) {
            *usage.entry(resource).or_default().entry(day).or_default() += amount;
        }
    }
    usage
}

/// Days when more is needed than there is. Materials cannot be overloaded.
pub fn overloads(project: &Project, usage: &Usage) -> Vec<(ResourceId, NaiveDate)> {
    let mut days = vec![];
    for r in project.resources.iter().filter(|r| r.kind != ResourceKind::Material) {
        let over = usage.get(&r.id).into_iter().flatten().filter(|(_, n)| **n > r.available + SPARE);
        days.extend(over.map(|(day, _)| (r.id, *day)));
    }
    days.sort_by_key(|(r, day)| (*day, *r));
    days
}

pub struct Levelled {
    pub project: Project,
    pub moved: HashSet<TaskId>,
    /// Overloads that delaying tasks cannot fix.
    pub left: usize,
}

/// Delays tasks until nothing is overloaded. Tasks are placed one at a time, the most urgent
/// first, each at the earliest time there is enough for it. A placed task never moves again,
/// and comes after everything it depends on, so this always ends.
pub fn level(project: &Project) -> Result<Levelled, Error> {
    let mut p = project.clone();
    let mut s = schedule(&p)?;
    let count = p.tasks.len();
    let places: HashMap<TaskId, usize> =
        p.tasks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    let (mut after, mut waits_for) = (vec![vec![]; count], vec![0; count]);
    for l in &p.links {
        after[places[&l.from]].push(places[&l.to]);
        waits_for[places[&l.to]] += 1;
    }
    let available: HashMap<ResourceId, f64> = p
        .resources
        .iter()
        .filter(|r| r.kind != ResourceKind::Material)
        .map(|r| (r.id, r.available + SPARE))
        .collect();
    let limited = |needs: Vec<(ResourceId, NaiveDate, f64)>| {
        needs.into_iter().filter(|n| available.contains_key(&n.0)).collect::<Vec<_>>()
    };

    // What is taken on each day, and when each of the tasks taking it finishes.
    let mut taken: HashMap<(ResourceId, NaiveDate), (f64, Vec<Time>)> = HashMap::new();
    let take = |needs: &[(ResourceId, NaiveDate, f64)], finish: Time, taken: &mut HashMap<_, _>| {
        for (r, day, n) in needs {
            let entry: &mut (f64, Vec<Time>) = taken.entry((*r, *day)).or_default();
            entry.0 += n;
            entry.1.push(finish);
        }
    };
    // Tasks that have started, or whose dates were fixed by hand, stay where they are.
    let can_wait = |t: &Task| {
        use Constraint::*;
        t.progress.is_none() && matches!(t.constraint, Asap | Alap | StartNoEarlier(_))
    };
    for t in p.tasks.iter().filter(|t| !can_wait(t)) {
        take(&limited(needs(&p, &s, t)), s.tasks[&t.id].finish, &mut taken);
    }

    let urgency: Vec<(Time, Time)> = p
        .tasks
        .iter()
        .map(|t| (s.tasks[&t.id].late_start, s.tasks[&t.id].early_start))
        .collect();
    let mut ready: BTreeSet<((Time, Time), usize)> =
        (0..count).filter(|i| waits_for[*i] == 0).map(|i| (urgency[i], i)).collect();
    let mut moved = HashSet::new();
    // Working out all the dates again is the slow part, so enormous jobs get fewer goes.
    let mut goes = (20_000_000 / (count + p.links.len() + 1)).clamp(300, 20_000);
    while let Some((_, i)) = ready.pop_first() {
        for next in &after[i] {
            waits_for[*next] -= 1;
            if waits_for[*next] == 0 {
                ready.insert((urgency[*next], *next));
            }
        }
        if !can_wait(&p.tasks[i]) {
            continue;
        }
        let as_it_was = p.tasks[i].constraint;
        loop {
            let wanted = limited(needs(&p, &s, &p.tasks[i]));
            let start = s.tasks[&p.tasks[i].id].start;
            let clash = wanted.iter().find(|(r, day, n)| {
                taken.get(&(*r, *day)).map_or(0.0, |t| t.0) + n > available[r]
            });
            let Some((r, day, n)) = clash else {
                take(&wanted, s.tasks[&p.tasks[i].id].finish, &mut taken);
                break;
            };
            if *n > available[r] || goes == 0 {
                // It needs more than there is, so waiting would not help.
                if p.tasks[i].constraint != as_it_was {
                    p.tasks[i].constraint = as_it_was;
                    moved.remove(&p.tasks[i].id);
                    s = schedule(&p)?;
                }
                let wanted = limited(needs(&p, &s, &p.tasks[i]));
                take(&wanted, s.tasks[&p.tasks[i].id].finish, &mut taken);
                break;
            }
            // Try again when the first of the tasks in the way is done.
            let done = taken.get(&(*r, *day)).into_iter().flat_map(|t| &t.1);
            let done = done.copied().filter(|t| *t > start).min();
            let next_day = (*day + Days::new(1)).and_time(NaiveTime::MIN);
            p.tasks[i].constraint = Constraint::StartNoEarlier(done.unwrap_or(next_day));
            moved.insert(p.tasks[i].id);
            goes -= 1;
            s = schedule(&p)?;
        }
    }
    let left = overloads(&p, &usage(&p, &s)).len();
    Ok(Levelled { project: p, moved, left })
}
