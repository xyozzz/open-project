//! Critical path calculation.
//!
//! Each task has a position: for work, the working minutes on its own calendar before it
//! starts; for a milestone, the moment itself. A link asks for a position, and is met when
//! no working time on the later task's calendar is missing. So a finish on Friday at 17:00
//! meets a link to Monday 08:00 on a Monday-to-Friday calendar.

use std::collections::{HashMap, HashSet};

use crate::calendar::{WorkTable, from_minutes, to_minutes};
use crate::{
    CalendarId, Constraint, Error, GroupId, LagOn, Link, LinkKind, Project, Task, TaskId, Time,
    Warning,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    /// When the last task finishes.
    pub finish: Time,
    pub tasks: HashMap<TaskId, TaskDates>,
    /// Groups with no tasks inside are left out.
    pub groups: HashMap<GroupId, GroupDates>,
    /// In the same order as the project's links.
    pub links: Vec<LinkResult>,
    pub warnings: Vec<Warning>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskDates {
    /// Planned dates. The early dates, unless the task is set to as late as possible.
    pub start: Time,
    pub finish: Time,
    pub early_start: Time,
    pub early_finish: Time,
    pub late_start: Time,
    pub late_finish: Time,
    /// Working minutes on the task's calendar. Negative means a required date is missed.
    pub total_float: i64,
    /// How far the task can slip without moving any other task's early dates.
    pub free_float: i64,
    pub critical: bool,
    /// What decides the early dates. Ties are all listed.
    pub drivers: Vec<Driver>,
    /// The planned dates of each piece of a split task. Empty if it is in one piece.
    pub pieces: Vec<(Time, Time)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    ProjectStart,
    Constraint,
    /// It has started, so this is what really happened.
    Actual,
    /// It has not started, so it cannot be before the progress date.
    ProgressDate,
    /// Index into the project's links.
    Link(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkResult {
    pub driving: bool,
    /// Spare working minutes on the later task's calendar.
    pub slack: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupDates {
    pub start: Time,
    pub finish: Time,
    pub total_float: i64,
    pub critical: bool,
}

struct Node<'a> {
    table: &'a WorkTable<'a>,
    /// From start to finish in working minutes, with any pauses.
    duration: i64,
    /// Where a task that has started is held.
    started: Option<i64>,
}

impl Node<'_> {
    fn is_milestone(&self) -> bool {
        self.duration == 0
    }
    fn position(&self, t: i64) -> Result<i64, Error> {
        let work = self.table.work_at(t)?; // also checks a milestone's date is in range
        Ok(if self.is_milestone() { t } else { work })
    }
    fn start(&self, position: i64) -> Result<i64, Error> {
        if self.is_milestone() { Ok(position) } else { self.table.start_at(position) }
    }
    fn finish(&self, position: i64) -> Result<i64, Error> {
        if self.is_milestone() { Ok(position) } else { self.table.finish_at(position + self.duration) }
    }
    /// Latest moment a link may ask this task to finish by, given its position.
    fn finish_allows(&self, position: i64) -> Result<i64, Error> {
        if self.is_milestone() { Ok(position) } else { self.table.start_at(position + self.duration) }
    }
    /// Latest position that starts at or before `t`.
    fn starting_by(&self, t: i64) -> Result<i64, Error> {
        let p = self.position(t)?;
        Ok(if self.start(p)? > t { p - 1 } else { p })
    }
    /// Latest position that finishes at or before `t`.
    fn finishing_by(&self, t: i64) -> Result<i64, Error> {
        Ok(self.position(t)? - self.duration)
    }
    /// Working minutes from one position to another.
    fn minutes(&self, from: i64, to: i64) -> Result<i64, Error> {
        if self.is_milestone() {
            Ok(self.table.work_at(to)? - self.table.work_at(from)?)
        } else {
            Ok(to - from)
        }
    }
}

struct Edge<'a> {
    from: usize,
    to: usize,
    kind: LinkKind,
    lag: i64,
    /// `None` counts elapsed time.
    lag_table: Option<&'a WorkTable<'a>>,
}

impl Edge<'_> {
    /// Earliest position of the later task that this link allows.
    fn lower_bound(&self, nodes: &[Node], from_position: i64) -> Result<i64, Error> {
        let (a, b) = (&nodes[self.from], &nodes[self.to]);
        let event = match self.kind {
            LinkKind::FinishToStart | LinkKind::FinishToFinish => a.finish(from_position)?,
            LinkKind::StartToStart | LinkKind::StartToFinish => a.start(from_position)?,
        };
        let event = match self.lag_table {
            _ if self.lag == 0 => event,
            None => event + self.lag,
            Some(table) => table.finish_at(table.work_at(event)? + self.lag)?,
        };
        let position = b.position(event)?;
        Ok(match self.kind {
            LinkKind::FinishToStart | LinkKind::StartToStart => position,
            LinkKind::FinishToFinish | LinkKind::StartToFinish => position - b.duration,
        })
    }

    /// Latest position of the earlier task that keeps the later one at `to_position`.
    fn upper_bound(&self, nodes: &[Node], to_position: i64) -> Result<i64, Error> {
        let (a, b) = (&nodes[self.from], &nodes[self.to]);
        let limit = match self.kind {
            LinkKind::FinishToStart | LinkKind::StartToStart => b.start(to_position)?,
            LinkKind::FinishToFinish | LinkKind::StartToFinish => b.finish_allows(to_position)?,
        };
        let limit = match self.lag_table {
            _ if self.lag == 0 => limit,
            None => limit - self.lag,
            Some(table) => table.start_at(table.work_at(limit)? - self.lag)?,
        };
        match self.kind {
            LinkKind::FinishToStart | LinkKind::FinishToFinish => a.finishing_by(limit),
            LinkKind::StartToStart | LinkKind::StartToFinish => a.starting_by(limit),
        }
    }
}

pub fn schedule(project: &Project) -> Result<Schedule, Error> {
    let mut tables: HashMap<CalendarId, WorkTable> = HashMap::new();
    for (id, calendar) in &project.calendars {
        if tables.insert(*id, WorkTable::new(*id, calendar, project.start)?).is_some() {
            return Err(Error::DuplicateCalendar(*id));
        }
    }
    let table = |id: CalendarId| tables.get(&id).ok_or(Error::UnknownCalendar(id));
    let default_table = table(project.default_calendar)?;

    let mut index = HashMap::new();
    let mut nodes = Vec::with_capacity(project.tasks.len());
    for (i, task) in project.tasks.iter().enumerate() {
        if index.insert(task.id, i).is_some() {
            return Err(Error::DuplicateTask(task.id));
        }
        let mut node = Node {
            table: task.calendar.map_or(Ok(default_table), table)?,
            duration: planned_length(task),
            started: None,
        };
        if let Some(started) = started(task) {
            node.duration = length_once_started(&node, task, started, project.progress_date)?;
            node.started = Some(node.position(to_minutes(started))?);
        }
        nodes.push(node);
    }

    let mut edges = Vec::with_capacity(project.links.len());
    let mut incoming = vec![vec![]; nodes.len()];
    let mut outgoing = vec![vec![]; nodes.len()];
    let mut seen = HashSet::new();
    for (i, link) in project.links.iter().enumerate() {
        let find = |id: TaskId| index.get(&id).copied().ok_or(Error::UnknownTask(id));
        let Link { from, to, kind, lag, lag_on } = *link;
        let (a, b) = (find(from)?, find(to)?);
        if a == b {
            return Err(Error::SelfLink(from));
        }
        if !seen.insert((from, to, kind)) {
            return Err(Error::DuplicateLink(from, to));
        }
        let lag_table = match lag_on {
            LagOn::Predecessor => Some(nodes[a].table),
            LagOn::Successor => Some(nodes[b].table),
            LagOn::Calendar(id) => Some(table(id)?),
            LagOn::Elapsed => None,
        };
        edges.push(Edge { from: a, to: b, kind, lag: lag as i64, lag_table });
        incoming[b].push(i);
        outgoing[a].push(i);
    }
    let order = link_order(project, &edges, &incoming, &outgoing)?;

    // Forward: the earliest each task can go.
    let project_start = to_minutes(project.start);
    let mut warnings = vec![];
    let mut early = vec![0; nodes.len()];
    let mut drivers = vec![vec![]; nodes.len()];
    let mut links = vec![LinkResult { driving: false, slack: 0 }; edges.len()];
    for &i in &order {
        let (node, task) = (&nodes[i], &project.tasks[i]);
        let mut bounds = vec![(node.position(project_start)?, Driver::ProjectStart)];
        for &e in &incoming[i] {
            bounds.push((edges[e].lower_bound(&nodes, early[edges[e].from])?, Driver::Link(e)));
        }
        match task.constraint {
            Constraint::StartNoEarlier(t) => {
                bounds.push((node.position(to_minutes(t))?, Driver::Constraint))
            }
            Constraint::FinishNoEarlier(t) => {
                bounds.push((node.finishing_by(to_minutes(t))?, Driver::Constraint))
            }
            _ => {}
        }
        if let Some(date) = project.progress_date {
            bounds.push((node.position(to_minutes(date))?, Driver::ProgressDate));
        }
        let mut position = bounds.iter().map(|b| b.0).max().expect("has the project start");
        if let Some(locked) = locked_position(node, task.constraint)? {
            if position > locked {
                warnings.push(Warning::ConstraintBroken(task.id));
            }
            let exact = match task.constraint {
                Constraint::MustStart(t) => node.start(locked)? == to_minutes(t),
                Constraint::MustFinish(t) => node.finish(locked)? == to_minutes(t),
                _ => true,
            };
            if !exact {
                warnings.push(Warning::LockedOutsideWork(task.id));
            }
            position = locked;
            bounds.push((locked, Driver::Constraint));
        }
        if let Some(actual) = node.started {
            position = actual;
            bounds.retain(|b| matches!(b.1, Driver::Link(_)));
            bounds.push((actual, Driver::Actual));
        }
        early[i] = position;
        for (bound, driver) in bounds {
            if bound == position {
                drivers[i].push(driver);
            }
            if let Driver::Link(e) = driver {
                links[e] =
                    LinkResult { driving: bound == position, slack: node.minutes(bound, position)? };
            }
        }
        // The project start is only worth naming when nothing else explains the date.
        if drivers[i].len() > 1 {
            drivers[i].retain(|d| *d != Driver::ProjectStart);
        }
    }

    let mut finish = project_start;
    for (node, &position) in nodes.iter().zip(&early) {
        finish = finish.max(node.finish(position)?);
    }
    let target = project.required_finish.map_or(finish, to_minutes);
    if finish > target {
        warnings.push(Warning::RequiredFinishMissed);
    }

    // Backward: the latest each task can go, and how far it can slip alone.
    let mut late = vec![0; nodes.len()];
    let mut free = vec![0; nodes.len()];
    let mut planned = early.clone();
    for &i in order.iter().rev() {
        let (node, task) = (&nodes[i], &project.tasks[i]);
        let latest = |end: i64, positions: &[i64]| -> Result<i64, Error> {
            let mut latest = node.finishing_by(end)?;
            for &e in &outgoing[i] {
                let to = &project.tasks[edges[e].to];
                let to_start = matches!(edges[e].kind, LinkKind::FinishToStart | LinkKind::StartToStart);
                // What has already happened cannot be held up.
                if to.progress.finished.is_some() || to_start && started(to).is_some() {
                    continue;
                }
                latest = latest.min(edges[e].upper_bound(&nodes, positions[edges[e].to])?);
            }
            Ok(latest)
        };
        late[i] = latest(target, &late)?;
        let limit = match task.constraint {
            _ if node.started.is_some() => None,
            Constraint::StartNoLater(t) => Some(node.starting_by(to_minutes(t))?),
            Constraint::FinishNoLater(t) => Some(node.finishing_by(to_minutes(t))?),
            _ => None,
        };
        if task.progress.finished.is_some() {
            late[i] = early[i]; // nothing can change it now
            continue;
        }
        if limit.is_some_and(|limit| early[i] > limit) {
            warnings.push(Warning::ConstraintBroken(task.id));
        }
        for limit in [limit, locked_position(node, task.constraint)?].into_iter().flatten() {
            late[i] = late[i].min(limit);
        }
        free[i] = node.minutes(early[i], latest(finish, &early)?)?;
        if task.constraint == Constraint::Alap && node.started.is_none() {
            planned[i] = latest(finish, &planned)?.max(early[i]);
        }
    }

    let mut tasks = HashMap::with_capacity(nodes.len());
    for (i, node) in nodes.iter().enumerate() {
        let task = &project.tasks[i];
        let total_float = node.minutes(early[i], late[i])?;
        let planned_finish = node.finish(planned[i])?;
        if task.deadline.is_some_and(|d| planned_finish > to_minutes(d)) {
            warnings.push(Warning::DeadlineMissed(task.id));
        }
        let mut pieces = vec![];
        if task.splits_in_use().next().is_some() && !remeasured(task, project.progress_date) {
            for (from, to) in task.pieces() {
                pieces.push((
                    from_minutes(node.table.start_at(planned[i] + from)?),
                    from_minutes(node.table.finish_at(planned[i] + to)?),
                ));
            }
        }
        tasks.insert(
            task.id,
            TaskDates {
                // What really happened may be outside working hours.
                start: started(task).unwrap_or(from_minutes(node.start(planned[i])?)),
                finish: task.progress.finished.unwrap_or(from_minutes(planned_finish)),
                early_start: from_minutes(node.start(early[i])?),
                early_finish: from_minutes(node.finish(early[i])?),
                late_start: from_minutes(node.start(late[i])?),
                late_finish: from_minutes(node.finish(late[i])?),
                total_float,
                free_float: free[i],
                critical: total_float <= 0 && task.progress.finished.is_none(),
                drivers: std::mem::take(&mut drivers[i]),
                pieces,
            },
        );
    }
    let groups = group_dates(project, &tasks)?;
    Ok(Schedule { finish: from_minutes(finish), tasks, groups, links, warnings })
}

fn planned_length(task: &Task) -> i64 {
    task.duration as i64 + task.splits_in_use().map(|s| s.gap as i64).sum::<i64>()
}

fn started(task: &Task) -> Option<Time> {
    task.progress.started.or(task.progress.finished)
}

/// The length comes from what has happened, so the planned pauses no longer mean anything.
fn remeasured(task: &Task, progress_date: Option<Time>) -> bool {
    task.progress.finished.is_some()
        || started(task).is_some_and(|s| progress_date.is_some_and(|date| date > s))
}

/// What is left of a task goes on from the progress date, however late that makes it.
fn length_once_started(
    node: &Node,
    task: &Task,
    started: Time,
    progress_date: Option<Time>,
) -> Result<i64, Error> {
    let since = |t: Time| -> Result<i64, Error> {
        let work = node.table.work_at(to_minutes(t))? - node.table.work_at(to_minutes(started))?;
        Ok(work.max(0))
    };
    if let Some(finished) = task.progress.finished {
        return since(finished);
    }
    match progress_date {
        Some(date) if date > started => {
            let left = 100 - task.progress.percent.min(100) as i64;
            Ok(since(date)? + (task.duration as i64 * left + 99) / 100)
        }
        _ => Ok(planned_length(task)),
    }
}

fn locked_position(node: &Node, constraint: Constraint) -> Result<Option<i64>, Error> {
    if node.started.is_some() {
        return Ok(None);
    }
    Ok(match constraint {
        Constraint::MustStart(t) => Some(node.position(to_minutes(t))?),
        Constraint::MustFinish(t) => Some(node.finishing_by(to_minutes(t))?),
        _ => None,
    })
}

/// Task indexes with every task after the ones it depends on.
fn link_order(
    project: &Project,
    edges: &[Edge],
    incoming: &[Vec<usize>],
    outgoing: &[Vec<usize>],
) -> Result<Vec<usize>, Error> {
    let mut waiting: Vec<usize> = incoming.iter().map(Vec::len).collect();
    let mut order: Vec<usize> = (0..waiting.len()).filter(|&i| waiting[i] == 0).collect();
    let mut next = 0;
    while next < order.len() {
        for &e in &outgoing[order[next]] {
            let to = edges[e].to;
            waiting[to] -= 1;
            if waiting[to] == 0 {
                order.push(to);
            }
        }
        next += 1;
    }
    let Some(stuck) = waiting.iter().position(|&n| n > 0) else {
        return Ok(order);
    };
    // Every stuck task waits on another stuck task, so walking back must meet the loop.
    let mut path = vec![stuck];
    loop {
        let here = path[path.len() - 1];
        let back = incoming[here]
            .iter()
            .map(|&e| edges[e].from)
            .find(|&from| waiting[from] > 0)
            .expect("a stuck task has a stuck predecessor");
        if let Some(at) = path.iter().position(|&i| i == back) {
            let ids = path[at..].iter().rev().map(|&i| project.tasks[i].id);
            return Err(Error::Loop(ids.collect()));
        }
        path.push(back);
    }
}

fn group_dates(
    project: &Project,
    tasks: &HashMap<TaskId, TaskDates>,
) -> Result<HashMap<GroupId, GroupDates>, Error> {
    let mut parents = HashMap::new();
    for g in &project.groups {
        if parents.insert(g.id, g.parent).is_some() {
            return Err(Error::DuplicateGroup(g.id));
        }
    }
    for g in &project.groups {
        let (mut at, mut steps) = (g.parent, 0);
        while let Some(id) = at {
            steps += 1;
            if steps > parents.len() {
                return Err(Error::GroupLoop(g.id));
            }
            at = *parents.get(&id).ok_or(Error::UnknownGroup(id))?;
        }
    }
    let mut groups: HashMap<GroupId, GroupDates> = HashMap::new();
    for task in &project.tasks {
        let t = &tasks[&task.id];
        let mut at = task.group;
        while let Some(id) = at {
            groups
                .entry(id)
                .and_modify(|g| {
                    g.start = g.start.min(t.start);
                    g.finish = g.finish.max(t.finish);
                    g.total_float = g.total_float.min(t.total_float);
                    g.critical |= t.critical;
                })
                .or_insert(GroupDates {
                    start: t.start,
                    finish: t.finish,
                    total_float: t.total_float,
                    critical: t.critical,
                });
            at = *parents.get(&id).ok_or(Error::UnknownGroup(id))?;
        }
    }
    Ok(groups)
}
