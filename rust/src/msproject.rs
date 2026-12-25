//! Swapping jobs with Microsoft Project (and programs that can read its XML files).
//!
//! The order of the elements follows Microsoft's own schema, as Project refuses other orders.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use chrono::{Days, NaiveDate, NaiveDateTime, NaiveTime};
use engine::outline::end_of;
use engine::{
    Assignment, Baseline, Calendar, CalendarId, Constraint, Exception, Group, GroupId, Item, LagOn, Line,
    Link, LinkKind, Project, Resource, ResourceId, ResourceKind, Schedule, Shift, Tag, TagId, Task, TaskId,
    Time,
};
use roxmltree::Node;

use crate::views::{set_tag, tag_value};

/// The numbers of the fields Text1 to Text10, which hold our tags.
const TEXT_FIELDS: [u32; 10] = [
    188743731, 188743734, 188743737, 188743740, 188743743, 188743746, 188743747, 188743748, 188743749,
    188743750,
];
const KINDS: [LinkKind; 4] = [
    LinkKind::FinishToFinish,
    LinkKind::FinishToStart,
    LinkKind::StartToFinish,
    LinkKind::StartToStart,
];
const MONEY: [(&str, &str); 5] = [("£", "GBP"), ("€", "EUR"), ("$", "USD"), ("¥", "JPY"), ("zł", "PLN")];

#[derive(Default)]
struct Xml {
    text: String,
    open: Vec<&'static str>,
}

impl Xml {
    fn put(&mut self, name: &str, value: impl std::fmt::Display) {
        let mut safe = String::new();
        for c in value.to_string().chars() {
            match c {
                '&' => safe.push_str("&amp;"),
                '<' => safe.push_str("&lt;"),
                '>' => safe.push_str("&gt;"),
                '\u{FFFE}' | '\u{FFFF}' => {}
                c if c.is_control() => safe.push(' '),
                c => safe.push(c),
            }
        }
        let _ = writeln!(self.text, "{:1$}<{name}>{safe}</{name}>", "", self.open.len());
    }
    fn put_if(&mut self, name: &str, value: Option<impl std::fmt::Display>) {
        if let Some(v) = value {
            self.put(name, v);
        }
    }
    fn inside(&mut self, name: &'static str, fill: impl FnOnce(&mut Self)) {
        let _ = writeln!(self.text, "{:1$}<{name}>", "", self.open.len());
        self.open.push(name);
        fill(self);
        self.open.pop();
        let _ = writeln!(self.text, "{:1$}</{name}>", "", self.open.len());
    }
}

fn time(t: Time) -> String {
    t.format("%Y-%m-%dT%H:%M:%S").to_string()
}
fn length(minutes: i64) -> String {
    format!("PT{}H{}M0S", minutes / 60, minutes % 60)
}
fn clock(minute: u16) -> String {
    format!("{:02}:{:02}:00", minute / 60 % 24, minute % 60)
}

/// Costs in these files are in hundredths, but prices are not.
fn pennies(amount: f64) -> f64 {
    (amount * 100.0).round()
}

fn put_shifts(x: &mut Xml, shifts: &[Shift]) {
    x.put("DayWorking", !shifts.is_empty() as u8);
    if !shifts.is_empty() {
        x.inside("WorkingTimes", |x| {
            for s in shifts {
                x.inside("WorkingTime", |x| {
                    x.put("FromTime", clock(s.start));
                    x.put("ToTime", clock(s.end));
                });
            }
        });
    }
}

/// The days that differ from the normal week, without overlaps, which Project does not allow.
fn separate(exceptions: &[Exception]) -> Vec<Exception> {
    let mut done: Vec<Exception> = vec![];
    // The last in the list wins, so it is placed first and the others fill the gaps.
    for e in exceptions.iter().rev() {
        let mut parts = vec![(e.from, e.to)];
        for d in &done {
            parts = parts
                .into_iter()
                .flat_map(|(a, b)| {
                    if b < d.from || a > d.to {
                        return vec![(a, b)];
                    }
                    let before = d.from.pred_opt().filter(|end| *end >= a).map(|end| (a, end));
                    let after = d.to.succ_opt().filter(|start| *start <= b).map(|start| (start, b));
                    before.into_iter().chain(after).collect()
                })
                .collect();
        }
        done.extend(parts.into_iter().map(|(from, to)| Exception { from, to, shifts: e.shifts.clone() }));
    }
    done.sort_by_key(|e| e.from);
    done
}

fn put_calendar(x: &mut Xml, id: CalendarId, c: &Calendar) {
    x.inside("Calendar", |x| {
        x.put("UID", id.0);
        x.put("Name", &c.name);
        x.put("IsBaseCalendar", 1);
        x.put("BaseCalendarUID", -1);
        x.inside("WeekDays", |x| {
            for day in 0..7 {
                x.inside("WeekDay", |x| {
                    x.put("DayType", day + 1); // 1 is Sunday
                    put_shifts(x, &c.week[(day + 6) % 7]);
                });
            }
        });
        let exceptions = separate(&c.exceptions);
        if !exceptions.is_empty() {
            x.inside("Exceptions", |x| {
                for e in exceptions {
                    x.inside("Exception", |x| {
                        x.put("EnteredByOccurrences", 0);
                        x.inside("TimePeriod", |x| {
                            x.put("FromDate", format!("{}T00:00:00", e.from));
                            x.put("ToDate", format!("{}T23:59:00", e.to));
                        });
                        x.put("Occurrences", (e.to - e.from).num_days() + 1);
                        x.put("Name", if e.shifts.is_empty() { "Holiday" } else { "Different hours" });
                        x.put("Type", 1);
                        put_shifts(x, &e.shifts);
                    });
                }
            });
        }
    });
}

/// What a file could not hold, as "2 pauses inside tasks".
fn note(notes: &mut Vec<String>, count: usize, one: &str, many: &str) {
    if count > 0 {
        notes.push(format!("{count} {}", if count == 1 { one } else { many }));
    }
}

/// Returns the file and what it has no room for.
pub fn write(p: &Project, s: &Schedule) -> (String, Vec<String>) {
    let mut notes = vec![];
    let lines = p.lines();
    let tasks: HashMap<TaskId, &Task> = p.tasks.iter().map(|t| (t.id, t)).collect();
    let costs: HashMap<TaskId, f64> =
        p.tasks.iter().map(|t| t.id).zip(engine::costs::task_costs(p)).collect();
    // Every line gets the number of its place, as groups and tasks share numbers in Project.
    let numbers: HashMap<Item, usize> = lines.iter().enumerate().map(|(i, l)| (l.item, i + 1)).collect();
    let mut links: HashMap<TaskId, Vec<&Link>> = HashMap::new();
    let (mut pairs, mut twice) = (HashSet::new(), 0);
    for l in &p.links {
        if pairs.insert((l.from, l.to)) {
            links.entry(l.to).or_default().push(l);
        } else {
            twice += 1; // Project allows one link between two tasks
        }
    }
    type Was = HashMap<TaskId, (Time, Time, Option<f64>)>;
    let baselines: Vec<Was> = p
        .baselines
        .iter()
        .take(11)
        .map(|b| {
            let costs: HashMap<TaskId, f64> = b.costs.iter().copied().collect();
            b.tasks.iter().map(|(id, a, z)| (*id, (*a, *z, costs.get(id).copied()))).collect()
        })
        .collect();
    let split = p.tasks.iter().filter(|t| s.tasks.get(&t.id).is_some_and(|d| d.pieces.len() > 1)).count();
    note(&mut notes, split, "pause inside a task", "pauses inside tasks");
    note(&mut notes, twice, "second link between the same tasks", "second links between the same tasks");
    note(&mut notes, p.tags.len().saturating_sub(10), "tag", "tags");
    note(&mut notes, p.baselines.len().saturating_sub(11), "baseline", "baselines");

    let main = p.calendar(None).cloned().unwrap_or_else(Calendar::standard);
    let day = main.day_minutes.max(1);
    let working_days = main.week.iter().filter(|d| !d.is_empty()).count() as u32;
    let edge = |last: bool| {
        let shifts = main.week.iter().find(|d| !d.is_empty());
        let minute = shifts.and_then(|d| if last { d.last().map(|s| s.end) } else { d.first().map(|s| s.start) });
        clock(minute.unwrap_or(if last { 1020 } else { 480 }))
    };

    let mut x = Xml::default();
    x.put("SaveVersion", 12);
    x.put("Name", &p.name);
    x.put("Title", &p.name);
    x.put("ScheduleFromStart", 1);
    x.put("StartDate", time(p.start));
    x.put("FinishDate", time(s.finish));
    x.put("CurrencyDigits", 2);
    x.put("CurrencySymbol", &p.currency);
    x.put("CurrencyCode", MONEY.iter().find(|m| m.0 == p.currency).map_or("USD", |m| m.1));
    x.put("CalendarUID", p.default_calendar.0);
    x.put("DefaultStartTime", edge(false));
    x.put("DefaultFinishTime", edge(true));
    x.put("MinutesPerDay", day);
    x.put("MinutesPerWeek", day * working_days.max(1));
    x.put("DaysPerMonth", 20);
    x.put("HonorConstraints", 1);
    x.put("NewTasksEffortDriven", 0);
    x.put_if("StatusDate", p.progress_date.map(time));
    if !p.tags.is_empty() {
        x.inside("ExtendedAttributes", |x| {
            for (i, (tag, field)) in p.tags.iter().zip(TEXT_FIELDS).enumerate() {
                x.inside("ExtendedAttribute", |x| {
                    x.put("FieldID", field);
                    x.put("FieldName", format!("Text{}", i + 1));
                    x.put("Alias", &tag.name);
                });
            }
        });
    }
    x.inside("Calendars", |x| p.calendars.iter().for_each(|(id, c)| put_calendar(x, *id, c)));

    x.inside("Tasks", |x| {
        for (i, line) in lines.iter().enumerate() {
            x.inside("Task", |x| {
                x.put("UID", i + 1);
                x.put("ID", i + 1);
                let id = match line.item {
                    Item::Task(id) => id,
                    Item::Group(id) => {
                        x.put_if("Name", p.groups.iter().find(|g| g.id == id).map(|g| &g.name));
                        x.put("Type", 1);
                        x.put("OutlineLevel", line.depth + 1);
                        if let Some(d) = s.groups.get(&id) {
                            x.put("Start", time(d.start));
                            x.put("Finish", time(d.finish));
                            x.put("Duration", length(main.work_between(d.start, d.finish)));
                            x.put("DurationFormat", 7);
                        }
                        x.put("Summary", 1);
                        return;
                    }
                };
                let (Some(t), Some(d)) = (tasks.get(&id), s.tasks.get(&id)) else { return };
                let calendar = p.calendar(t.calendar).unwrap_or(&main);
                let whole = calendar.work_between(d.start, d.finish);
                let duration = if d.pieces.len() > 1 { whole } else { t.duration as i64 };
                x.put("Name", &t.name);
                x.put("Type", 1); // more people do not make it shorter
                x.put("OutlineLevel", line.depth + 1);
                x.put("Start", time(d.start));
                x.put("Finish", time(d.finish));
                x.put("Duration", length(duration));
                x.put("DurationFormat", 7);
                x.put("EffortDriven", 0);
                x.put("Estimated", 0);
                x.put("Milestone", (t.duration == 0) as u8);
                x.put("Summary", 0);
                x.put("FixedCost", pennies(t.cost));
                x.put("PercentComplete", t.progress.percent);
                x.put("Cost", pennies(costs.get(&id).copied().unwrap_or(0.0)));
                x.put_if("ActualStart", t.progress.started.map(time));
                x.put_if("ActualFinish", t.progress.finished.map(time));
                x.put_if("ActualCost", t.spent.map(pennies));
                use Constraint::*;
                let (kind, date) = match t.constraint {
                    Asap => (0, None),
                    Alap => (1, None),
                    MustStart(t) => (2, Some(t)),
                    MustFinish(t) => (3, Some(t)),
                    StartNoEarlier(t) => (4, Some(t)),
                    StartNoLater(t) => (5, Some(t)),
                    FinishNoEarlier(t) => (6, Some(t)),
                    FinishNoLater(t) => (7, Some(t)),
                };
                x.put("ConstraintType", kind);
                x.put("CalendarUID", t.calendar.map_or(-1, |c| c.0 as i64));
                x.put_if("ConstraintDate", date.map(time));
                x.put_if("Deadline", t.deadline.map(time));
                x.put("IgnoreResourceCalendar", t.calendar.is_some() as u8);
                for l in links.get(&id).into_iter().flatten() {
                    x.inside("PredecessorLink", |x| {
                        x.put_if("PredecessorUID", numbers.get(&Item::Task(l.from)));
                        x.put("Type", KINDS.iter().position(|k| *k == l.kind).unwrap_or(1));
                        x.put("CrossProject", 0);
                        x.put("LinkLag", l.lag as i64 * 10);
                        x.put("LagFormat", if l.lag_on == LagOn::Elapsed { 8 } else { 7 });
                    });
                }
                for (tag, field) in p.tags.iter().zip(TEXT_FIELDS) {
                    if let Some(v) = tag_value(p, t, tag.id) {
                        x.inside("ExtendedAttribute", |x| {
                            x.put("FieldID", field);
                            x.put("Value", &v.name);
                        });
                    }
                }
                for (number, b) in baselines.iter().enumerate() {
                    if let Some((start, finish, cost)) = b.get(&id) {
                        x.inside("Baseline", |x| {
                            x.put("Number", number);
                            x.put("Start", time(*start));
                            x.put("Finish", time(*finish));
                            x.put("Duration", length(calendar.work_between(*start, *finish)));
                            x.put("DurationFormat", 7);
                            x.put_if("Cost", cost.map(pennies));
                        });
                    }
                }
            });
        }
    });

    x.inside("Resources", |x| {
        for r in &p.resources {
            x.inside("Resource", |x| {
                let material = r.kind == ResourceKind::Material;
                x.put("UID", r.id.0);
                x.put("ID", r.id.0);
                x.put("Name", &r.name);
                x.put("Type", !material as u8);
                x.put("Group", format!("{:?}", r.kind));
                if !material {
                    x.put("MaxUnits", r.available);
                }
                x.put("AccrueAt", 3);
                // Prices are for an hour whatever they are shown as.
                x.put("StandardRate", if material { r.rate } else { r.rate * 60.0 / day as f64 });
                x.put("StandardRateFormat", if material { 8 } else { 3 });
                if !material {
                    x.put("CalendarUID", p.default_calendar.0);
                }
            });
        }
    });
    x.inside("Assignments", |x| {
        let mut number = 0;
        for t in &p.tasks {
            for a in &t.resources {
                let Some(r) = p.resources.iter().find(|r| r.id == a.resource) else { continue };
                let material = r.kind == ResourceKind::Material;
                number += 1;
                x.inside("Assignment", |x| {
                    x.put("UID", number);
                    x.put_if("TaskUID", numbers.get(&Item::Task(t.id)));
                    x.put("ResourceUID", r.id.0);
                    x.put("HasFixedRateUnits", 1);
                    x.put("FixedMaterial", material as u8);
                    x.put("Units", a.amount);
                    let minutes = if material { a.amount * 60.0 } else { a.amount * t.duration as f64 };
                    x.put("Work", length(minutes.round() as i64));
                });
            }
        }
    });

    let head = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
    let text = format!("{head}<Project xmlns=\"http://schemas.microsoft.com/project\">\n{}</Project>\n", x.text);
    (text, notes)
}

fn child<'a>(node: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    node.children().find(|c| c.tag_name().name() == name)
}
fn all<'a>(node: Node<'a, 'a>, list: &str, name: &'static str) -> impl Iterator<Item = Node<'a, 'a>> {
    child(node, list).into_iter().flat_map(|l| l.children()).filter(move |c| c.tag_name().name() == name)
}
fn text<'a>(node: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    child(node, name)?.text().map(str::trim).filter(|t| !t.is_empty())
}
fn number<T: std::str::FromStr>(node: Node, name: &str) -> Option<T> {
    text(node, name)?.parse().ok()
}
fn amount(node: Node, name: &str) -> Option<f64> {
    number(node, name).filter(|n: &f64| n.is_finite())
}
fn is_on(node: Node, name: &str) -> bool {
    matches!(text(node, name), Some("1" | "true"))
}
fn date(node: Node, name: &str) -> Option<Time> {
    let text = text(node, name)?;
    let time = NaiveDateTime::parse_from_str(text.get(..19)?, "%Y-%m-%dT%H:%M:%S").ok()?;
    time.with_second_zero()
}

trait Minutes: Sized {
    fn with_second_zero(self) -> Option<Self>;
}
impl Minutes for Time {
    /// Our times are in whole minutes.
    fn with_second_zero(self) -> Option<Self> {
        use chrono::Timelike;
        self.with_second(0)?.with_nanosecond(0)
    }
}

/// Reads a length such as "PT40H30M0S" in minutes.
fn read_length(text: &str) -> Option<f64> {
    let (days, clock) = text.strip_prefix('P')?.split_once('T').unwrap_or((&text[1..], ""));
    let mut total = 0.0;
    for (part, units) in [(days, &[('D', 1440.0)][..]), (clock, &[('H', 60.0), ('M', 1.0), ('S', 1.0 / 60.0)])] {
        let mut rest = part;
        while !rest.is_empty() {
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
            let unit = units.iter().find(|u| rest[end..].starts_with(u.0))?;
            total += rest[..end].parse::<f64>().ok()? * unit.1;
            rest = &rest[end + 1..];
        }
    }
    Some(total)
}

fn read_shifts(node: Node) -> Vec<Shift> {
    let minute = |node, name| {
        let t = NaiveTime::parse_from_str(text(node, name)?.get(..8)?, "%H:%M:%S").ok()?;
        use chrono::Timelike;
        Some((t.hour() * 60 + t.minute()) as u16)
    };
    let mut shifts: Vec<Shift> = all(node, "WorkingTimes", "WorkingTime")
        .filter_map(|w| {
            let (start, end) = (minute(w, "FromTime")?, minute(w, "ToTime")?);
            Some(Shift { start, end: if end == 0 { 1440 } else { end } })
        })
        .filter(|s| s.start < s.end)
        .collect();
    shifts.sort_by_key(|s| s.start);
    shifts.dedup_by(|b, a| b.start < a.end); // overlapping hours would not be accepted
    shifts
}

fn read_calendar(node: Node, bases: &HashMap<u64, Calendar>, day_minutes: u32) -> Calendar {
    let base = number(node, "BaseCalendarUID").and_then(|id: u64| bases.get(&id));
    let mut c = base.cloned().unwrap_or_else(Calendar::standard);
    c.name = text(node, "Name").unwrap_or("Calendar").into();
    let period = |node| {
        let p = child(node, "TimePeriod")?;
        let (from, to) = (date(p, "FromDate")?.date(), date(p, "ToDate")?.date());
        (from <= to).then_some((from, to))
    };
    for d in all(node, "WeekDays", "WeekDay") {
        let shifts = if is_on(d, "DayWorking") { read_shifts(d) } else { vec![] };
        match number(d, "DayType") {
            Some(day @ 1..=7) => c.week[(day + 5) % 7] = shifts,
            // Old files keep holidays here. Newer ones repeat them below.
            _ if child(node, "Exceptions").is_none() => {
                if let Some((from, to)) = period(d) {
                    c.exceptions.push(Exception { from, to, shifts });
                }
            }
            _ => {}
        }
    }
    for e in all(node, "Exceptions", "Exception") {
        let shifts = if is_on(e, "DayWorking") { read_shifts(e) } else { vec![] };
        let Some((from, to)) = period(e) else { continue };
        // "Every year" and the like: the dates are worked out one by one.
        let (kind, every) = (number(e, "Type").unwrap_or(1), number(e, "Period").unwrap_or(1).max(1));
        let single = |d: NaiveDate| Exception { from: d, to: d, shifts: shifts.clone() };
        match kind {
            2 | 3 => {
                use chrono::Datelike;
                let (month, day): (u32, u32) =
                    (number(e, "Month").map_or(from.month(), |m: u32| m + 1), number(e, "MonthDay").unwrap_or(from.day()));
                let years = (from.year()..=to.year().min(from.year() + 100)).filter_map(|y| NaiveDate::from_ymd_opt(y, month, day));
                c.exceptions.extend(years.filter(|d| kind == 2 && (from..=to).contains(d)).map(single));
            }
            1 | 7 if every > 1 => {
                let days = (0..3660).map(|i| from + Days::new(i * every)).take_while(|d| *d <= to);
                c.exceptions.extend(days.map(single));
            }
            _ => c.exceptions.push(Exception { from, to, shifts }),
        }
    }
    let work = |d: &Vec<Shift>| d.iter().map(|s| (s.end - s.start) as u32).sum::<u32>();
    let first = c.week.iter().map(work).find(|w| *w > 0);
    let has_usual = c.week.iter().any(|d| work(d) == day_minutes);
    c.day_minutes = if has_usual { day_minutes } else { first.unwrap_or(day_minutes) };
    c
}

/// Our lists split names on commas, and a name may only be used once.
fn resource_name(wanted: &str, used: &mut HashSet<String>) -> String {
    let clean = wanted.replace([',', ';'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = if clean.is_empty() { "No name".to_owned() } else { clean };
    let mut name = clean.clone();
    let mut n = 2;
    while !used.insert(name.to_lowercase()) {
        name = format!("{clean} ({n})");
        n += 1;
    }
    name
}

/// Returns the job and what was left out of it.
pub fn read(bytes: &[u8]) -> Result<(Project, Vec<String>), String> {
    let source = std::str::from_utf8(bytes).map_err(|_| "it is not written in UTF-8")?;
    let source = source.trim_start_matches('\u{FEFF}');
    let options = roxmltree::ParsingOptions { allow_dtd: false, ..Default::default() };
    let document = roxmltree::Document::parse_with_options(source, options).map_err(|e| e.to_string())?;
    let root = document.root_element();
    if root.tag_name().name() != "Project" || child(root, "Tasks").is_none() {
        return Err("it is not a Microsoft Project XML file".into());
    }
    let day = number(root, "MinutesPerDay").filter(|d| (1..=1440).contains(d)).unwrap_or(480);
    let start = date(root, "StartDate")
        .or_else(|| all(root, "Tasks", "Task").filter_map(|t| date(t, "Start")).min())
        .ok_or("it has no start date")?;
    let mut p = crate::blank(text(root, "Name").unwrap_or("Project"), start.date());
    p.name = text(root, "Title").map_or(p.name.trim_end_matches(".xml").to_owned(), Into::into);
    p.start = start;
    p.progress_date = date(root, "StatusDate");
    p.currency = text(root, "CurrencySymbol").unwrap_or("").into();
    let mut notes = vec![];

    // Calendars that others are based on come first, whatever their order in the file.
    let nodes: Vec<Node> = all(root, "Calendars", "Calendar").collect();
    let mut calendars: HashMap<u64, Calendar> = HashMap::new();
    for based in [false, true] {
        for n in &nodes {
            let has_base = number(*n, "BaseCalendarUID").is_some_and(|b: i64| b > 0);
            if let Some(id) = number(*n, "UID").filter(|_| has_base == based) {
                let calendar = read_calendar(*n, &calendars, day);
                calendars.insert(id, calendar);
            }
        }
    }
    let main = number(root, "CalendarUID").filter(|id| calendars.contains_key(id));
    // Every person has a calendar in these files. Only those that tasks use are wanted.
    let mut wanted: Vec<u64> =
        nodes.iter().filter(|n| is_on(**n, "IsBaseCalendar")).filter_map(|n| number(*n, "UID")).collect();
    wanted.extend(main);
    wanted.extend(all(root, "Tasks", "Task").filter_map(|t| number::<u64>(t, "CalendarUID")));
    wanted.sort();
    wanted.dedup();
    let works = |c: &Calendar| c.week.iter().any(|d| !d.is_empty());
    wanted.retain(|id| calendars.get(id).is_some_and(works));
    if !wanted.is_empty() {
        p.calendars = wanted.iter().map(|id| (CalendarId(*id as _), calendars[id].clone())).collect();
        let main = main.filter(|id| wanted.contains(id)).unwrap_or(wanted[0]);
        p.default_calendar = CalendarId(main as _);
    }

    let mut fields: HashMap<&str, TagId> = HashMap::new();
    for f in all(root, "ExtendedAttributes", "ExtendedAttribute") {
        let is_text = text(f, "FieldName").is_some_and(|n| n.starts_with("Text"));
        if let (true, Some(id), Some(name)) = (is_text, text(f, "FieldID"), text(f, "Alias")) {
            let tag = TagId(p.tags.len() as u64 + 1);
            p.tags.push(Tag { id: tag, name: name.into(), values: vec![] });
            fields.insert(id, tag);
        }
    }

    let nodes: Vec<Node> = all(root, "Tasks", "Task")
        .filter(|t| !is_on(*t, "IsNull") && number(*t, "OutlineLevel") != Some(0) && number(*t, "UID") != Some(0))
        .collect();
    let level = |i: usize| nodes.get(i).and_then(|n| number(*n, "OutlineLevel")).unwrap_or(1usize);
    let round_the_clock = CalendarId(p.calendars.iter().map(|c| c.0.0).max().unwrap_or(0) + 1);
    let mut lines: Vec<Line> = vec![];
    let mut place_of: HashMap<u64, usize> = HashMap::new();
    let mut seen_dates: Vec<(TaskId, Time)> = vec![];
    let (mut switched_off, mut on_groups) = (0, 0);
    let mut baselines: std::collections::BTreeMap<u32, Baseline> = Default::default();
    for (i, n) in nodes.iter().copied().enumerate() {
        if text(n, "Active") == Some("0") {
            switched_off += 1;
            continue;
        }
        let Some(uid) = number::<u64>(n, "UID") else { continue };
        let name = text(n, "Name").unwrap_or("No name").to_owned();
        let depth = (level(i) - 1).min(lines.last().map_or(0, |l| l.depth + 1));
        place_of.insert(uid, lines.len());
        if is_on(n, "Summary") || level(i + 1) > level(i) {
            lines.push(Line { item: Item::Group(GroupId(uid)), depth });
            p.groups.push(Group { id: GroupId(uid), name, parent: None });
            on_groups += (date(n, "Deadline").is_some() || number(n, "ConstraintType").is_some_and(|c: u8| c > 1)) as usize;
            continue;
        }
        lines.push(Line { item: Item::Task(TaskId(uid)), depth });
        let minutes = text(n, "Duration").and_then(read_length).unwrap_or(0.0).round();
        let mut t = Task::new(TaskId(uid), name, minutes.clamp(0.0, i32::MAX as f64) as u32);
        t.calendar = number(n, "CalendarUID").map(|c: i64| CalendarId(c.max(0) as _));
        t.calendar = t.calendar.filter(|id| p.calendars.iter().any(|c| c.0 == *id) && *id != p.default_calendar);
        if matches!(number(n, "DurationFormat"), Some(4 | 6 | 8 | 10 | 12 | 36 | 38 | 40 | 42 | 44)) && t.duration > 0 {
            if !p.calendars.iter().any(|c| c.0 == round_the_clock) {
                p.calendars.push((round_the_clock, Calendar::continuous()));
            }
            t.calendar = Some(round_the_clock);
        }
        let when = date(n, "ConstraintDate");
        t.constraint = match (number(n, "ConstraintType").unwrap_or(0), when) {
            (1, _) => Constraint::Alap,
            (2, Some(d)) => Constraint::MustStart(d),
            (3, Some(d)) => Constraint::MustFinish(d),
            (4, Some(d)) => Constraint::StartNoEarlier(d),
            (5, Some(d)) => Constraint::StartNoLater(d),
            (6, Some(d)) => Constraint::FinishNoEarlier(d),
            (7, Some(d)) => Constraint::FinishNoLater(d),
            _ => Constraint::Asap,
        };
        // Tasks scheduled by hand stay where they were put.
        if let (true, Some(d)) = (is_on(n, "Manual"), date(n, "ManualStart").or(date(n, "Start"))) {
            t.constraint = Constraint::MustStart(d);
        }
        t.deadline = date(n, "Deadline");
        t.cost = amount(n, "FixedCost").unwrap_or(0.0) / 100.0;
        let percent = amount(n, "PercentComplete").unwrap_or(0.0).clamp(0.0, 100.0) as u8;
        t.progress.started = date(n, "ActualStart").or(date(n, "Start").filter(|_| percent > 0));
        t.progress.finished = date(n, "ActualFinish").or(date(n, "Finish").filter(|_| percent == 100));
        t.progress.percent = if t.progress.finished.is_some() { 100 } else { percent };
        t.spent = amount(n, "ActualCost").filter(|c| *c != 0.0).map(|c| c / 100.0);
        for b in n.children().filter(|c| c.tag_name().name() == "Baseline") {
            if let (Some(from), Some(to)) = (date(b, "Start"), date(b, "Finish")) {
                let number = number(b, "Number").unwrap_or(0);
                let name = if number == 0 { "Baseline".into() } else { format!("Baseline {number}") };
                let all = baselines.entry(number).or_insert(Baseline { name, tasks: vec![], costs: vec![] });
                all.tasks.push((t.id, from, to));
                all.costs.extend(amount(b, "Cost").map(|c| (t.id, c / 100.0)));
            }
        }
        seen_dates.extend(date(n, "Finish").map(|d| (t.id, d)));
        p.tasks.push(t);
        for f in n.children().filter(|c| c.tag_name().name() == "ExtendedAttribute") {
            let tag = text(f, "FieldID").and_then(|id| fields.get(id));
            if let (Some(tag), Some(value)) = (tag, text(f, "Value")) {
                let place = p.tasks.len() - 1;
                set_tag(&mut p, place, *tag, value);
            }
        }
    }
    p.baselines = baselines.into_values().collect();
    note(&mut notes, switched_off, "inactive task", "inactive tasks");
    note(&mut notes, on_groups, "fixed date on a group", "fixed dates on groups");

    // A link to or from a group joins every task inside it.
    let inside = |place: usize| -> Vec<TaskId> {
        let block = &lines[place..end_of(&lines, place)];
        block.iter().filter_map(|l| if let Item::Task(id) = l.item { Some(id) } else { None }).collect()
    };
    let (mut lost, mut known) = (0, HashSet::new());
    for n in &nodes {
        let Some(to) = number(*n, "UID").and_then(|id: u64| place_of.get(&id)) else { continue };
        for l in n.children().filter(|c| c.tag_name().name() == "PredecessorLink") {
            let from = number(l, "PredecessorUID").and_then(|id: u64| place_of.get(&id));
            let Some(from) = from.filter(|_| !is_on(l, "CrossProject")) else {
                lost += 1;
                continue;
            };
            let kind = KINDS[number(l, "Type").filter(|k| *k < 4).unwrap_or(1usize)];
            let (a, b) = (inside(*from), inside(*to));
            let single = |place: usize| matches!(lines[place].item, Item::Task(_));
            // Only "all of these, then all of those" means the same when taken apart.
            let from_ok = single(*from) || matches!(kind, LinkKind::FinishToStart | LinkKind::FinishToFinish);
            let to_ok = single(*to) || matches!(kind, LinkKind::FinishToStart | LinkKind::StartToStart);
            if !from_ok || !to_ok || a.len() * b.len() > 2000 {
                lost += 1;
                continue;
            }
            let tenths: f64 = amount(l, "LinkLag").unwrap_or(0.0);
            let format: u32 = number(l, "LagFormat").unwrap_or(7);
            for from in &a {
                for to in b.iter().filter(|to| *to != from) {
                    let mut link = Link::new(*from, *to, kind);
                    link.lag = (tenths / 10.0).round().clamp(-1e9, 1e9) as i32;
                    if matches!(format, 19 | 51) {
                        // A share of the first task's length.
                        let length = p.tasks.iter().find(|t| t.id == *from).map_or(0, |t| t.duration);
                        link.lag = (length as f64 * tenths / 100.0).round() as i32;
                    }
                    if matches!(format, 4 | 6 | 8 | 10 | 12 | 20 | 36 | 38 | 40 | 42 | 44 | 52) {
                        link.lag_on = LagOn::Elapsed;
                    }
                    if known.insert((*from, *to, kind)) {
                        p.links.push(link);
                    }
                }
            }
        }
    }
    note(&mut notes, lost, "link that is not between two tasks here", "links that are not between two tasks here");

    let mut used = HashSet::new();
    let mut money_only = 0;
    for r in all(root, "Resources", "Resource") {
        let Some(id) = number(r, "UID").filter(|id: &u64| *id > 0 && !is_on(r, "IsNull")) else { continue };
        let kind = match (number(r, "Type"), text(r, "Group")) {
            _ if is_on(r, "IsCostResource") => {
                money_only += 1;
                continue;
            }
            (Some(0), _) => ResourceKind::Material,
            (_, Some("Machine")) => ResourceKind::Machine,
            _ => ResourceKind::Person,
        };
        let rate = amount(r, "StandardRate").unwrap_or(0.0).max(0.0);
        let pay_day = p.calendar(None).map_or(day, |c| c.day_minutes);
        p.resources.push(Resource {
            id: ResourceId(id),
            name: resource_name(text(r, "Name").unwrap_or_default(), &mut used),
            kind,
            available: if kind == ResourceKind::Material { 0.0 } else { amount(r, "MaxUnits").unwrap_or(1.0).max(0.0) },
            rate: if kind == ResourceKind::Material {
                rate
            } else {
                (rate * pay_day as f64 / 60.0 * 1e4).round() / 1e4 // undo the rounding of the hourly price
            },
        });
    }
    note(&mut notes, money_only, "cost resource", "cost resources");
    let places: HashMap<TaskId, usize> = p.tasks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    for a in all(root, "Assignments", "Assignment") {
        let resource = number(a, "ResourceUID").map(ResourceId);
        let place = number(a, "TaskUID").and_then(|id| places.get(&TaskId(id)));
        let amount = amount(a, "Units").filter(|n| *n > 0.0);
        if let (Some(resource), Some(place), Some(amount)) = (resource, place, amount)
            && p.resources.iter().any(|r| r.id == resource)
            && !p.tasks[*place].resources.iter().any(|r| r.resource == resource)
        {
            p.tasks[*place].resources.push(Assignment { resource, amount });
        }
    }
    p.set_lines(&lines);

    if let Ok(s) = engine::schedule(&p) {
        let moved = |(id, d): &&(TaskId, Time)| s.tasks.get(id).is_some_and(|n| n.finish.date() != d.date());
        let moved = seen_dates.iter().filter(moved).count();
        if moved > 0 {
            let tasks = if moved == 1 { "1 task finishes".into() } else { format!("{moved} tasks finish") };
            notes.push(format!("{tasks} on a different day than in the file"));
        }
    }
    Ok((p, notes))
}

#[cfg(test)]
mod tests {
    use engine::Progress;

    use super::*;
    use crate::files::big_example;

    fn rich() -> Project {
        let mut p = big_example().unwrap();
        let s = engine::schedule(&p).unwrap();
        crate::people::set_resources(&mut p, 1, vec![("Joiner".into(), 2.5), ("Sand & <gravel>".into(), 30.0)]);
        p.resources[1].kind = ResourceKind::Material;
        p.resources[1].available = 0.0;
        (p.resources[0].rate, p.resources[1].rate) = (187.33, 12.5);
        p.tasks[2].cost = 99.95;
        p.tasks[0].spent = Some(1200.0);
        p.tasks[3].deadline = Some(s.finish);
        p.tasks[5].constraint = Constraint::StartNoEarlier(p.start + chrono::TimeDelta::days(30));
        let first = s.tasks[&p.tasks[0].id].clone();
        p.tasks[0].progress = Progress { percent: 100, started: Some(first.start), finished: Some(first.finish) };
        let (tasks, costs) = (
            p.tasks.iter().map(|t| (t.id, s.tasks[&t.id].start, s.tasks[&t.id].finish)).collect(),
            p.tasks.iter().map(|t| (t.id, 10.5)).collect(),
        );
        p.baselines = vec![Baseline { name: "Baseline".into(), tasks, costs }];
        p
    }

    #[test]
    fn there_and_back_again() {
        let p = rich();
        let s = engine::schedule(&p).unwrap();
        let (text, _) = write(&p, &s);
        let (q, notes) = read(text.as_bytes()).unwrap();
        assert_eq!(notes, Vec::<String>::new());
        let r = engine::schedule(&q).unwrap();
        assert_eq!((q.tasks.len(), q.groups.len(), q.name.as_str()), (p.tasks.len(), p.groups.len(), p.name.as_str()));
        let depths = |p: &Project| p.lines().iter().map(|l| l.depth).collect::<Vec<_>>();
        assert_eq!(depths(&q), depths(&p));
        for (a, b) in p.tasks.iter().zip(&q.tasks) {
            let (x, y) = (&s.tasks[&a.id], &r.tasks[&b.id]);
            assert_eq!((&a.name, a.duration, x.start, x.finish), (&b.name, b.duration, y.start, y.finish));
            assert_eq!((a.constraint, a.deadline, a.progress, a.cost, a.spent), (b.constraint, b.deadline, b.progress, b.cost, b.spent));
            let tags = |p: &Project, t: &Task| p.tags.iter().map(|g| tag_value(p, t, g.id).map(|v| v.name.clone())).collect::<Vec<_>>();
            assert_eq!(tags(&p, a), tags(&q, b));
            assert_eq!(crate::people::show_resources(&p, a), crate::people::show_resources(&q, b));
        }
        assert_eq!(engine::costs::task_costs(&p).len(), engine::costs::task_costs(&q).len());
        let total = |p: &Project| engine::costs::task_costs(p).iter().sum::<f64>();
        assert!((total(&p) - total(&q)).abs() < 0.01, "{} {}", total(&p), total(&q));
        assert_eq!(p.resources.iter().map(|r| (r.kind, r.available)).collect::<Vec<_>>(), q.resources.iter().map(|r| (r.kind, r.available)).collect::<Vec<_>>());
        assert_eq!(q.baselines[0].tasks.len(), p.tasks.len());
        assert_eq!(q.baselines[0].costs[3].1, 10.5);
        assert!(text.contains("<FixedCost>9995</FixedCost>") && text.contains("<ActualCost>120000</ActualCost>"));
        // Once more gives exactly the same file.
        assert_eq!(write(&q, &r).0, text);

        // To check against Microsoft's own schema: MSPROJECT=/some/file.xml cargo test there_and
        if let Some(to) = std::env::var_os("MSPROJECT") {
            std::fs::write(to, text).unwrap();
        }
    }

    #[test]
    fn overlapping_holidays_are_taken_apart() {
        let day = |d| NaiveDate::from_ymd_opt(2027, 5, d).unwrap();
        let half = vec![Shift { start: 480, end: 720 }];
        let list = [
            Exception { from: day(1), to: day(20), shifts: vec![] },
            Exception { from: day(5), to: day(6), shifts: half.clone() },
            Exception { from: day(20), to: day(22), shifts: half },
        ];
        let apart = separate(&list);
        assert_eq!(apart.iter().map(|e| (e.from, e.to)).collect::<Vec<_>>(), [
            (day(1), day(4)), (day(5), day(6)), (day(7), day(19)), (day(20), day(22))
        ]);
        let calendar = |exceptions: &[Exception]| Calendar { exceptions: exceptions.into(), ..Calendar::standard() };
        for d in 1..=31 {
            assert_eq!(calendar(&list).shifts_on(day(d)), calendar(&apart).shifts_on(day(d)));
        }
    }

    #[test]
    fn a_file_from_another_program() {
        // Links on groups, one inactive task, an elapsed duration, a manual task and a yearly holiday.
        let file = r#"<?xml version="1.0"?><Project xmlns="http://schemas.microsoft.com/project">
          <Name>job.xml</Name><StartDate>2027-01-04T08:00:00</StartDate><CalendarUID>1</CalendarUID>
          <MinutesPerDay>480</MinutesPerDay><CurrencySymbol>$</CurrencySymbol>
          <Calendars><Calendar><UID>1</UID><Name>Standard</Name><IsBaseCalendar>1</IsBaseCalendar>
            <Exceptions><Exception><TimePeriod><FromDate>2027-01-01T00:00:00</FromDate><ToDate>2030-01-06T23:59:00</ToDate></TimePeriod>
              <Type>2</Type><Month>0</Month><MonthDay>6</MonthDay><DayWorking>0</DayWorking></Exception></Exceptions></Calendar>
            <Calendar><UID>5</UID><Name>Bob</Name><IsBaseCalendar>0</IsBaseCalendar><BaseCalendarUID>1</BaseCalendarUID></Calendar></Calendars>
          <Tasks>
            <Task><UID>0</UID><Name>job</Name><OutlineLevel>0</OutlineLevel><Summary>1</Summary></Task>
            <Task><UID>10</UID><Name>First</Name><OutlineLevel>1</OutlineLevel><Summary>1</Summary></Task>
            <Task><UID>11</UID><Name>A</Name><OutlineLevel>2</OutlineLevel><Duration>PT24H0M0S</Duration></Task>
            <Task><UID>12</UID><Name>B</Name><OutlineLevel>2</OutlineLevel><Duration>PT8H0M0S</Duration></Task>
            <Task><UID>13</UID><Name>Off</Name><OutlineLevel>2</OutlineLevel><Active>0</Active></Task>
            <Task><IsNull>1</IsNull><UID>14</UID></Task>
            <Task><UID>20</UID><Name>Cure</Name><OutlineLevel>1</OutlineLevel><Duration>PT48H0M0S</Duration><DurationFormat>8</DurationFormat>
              <PredecessorLink><PredecessorUID>10</PredecessorUID><Type>1</Type></PredecessorLink>
              <PredecessorLink><PredecessorUID>10</PredecessorUID><Type>3</Type></PredecessorLink></Task>
            <Task><UID>21</UID><Name>By hand</Name><OutlineLevel>1</OutlineLevel><Manual>1</Manual><Start>2027-01-20T08:00:00</Start><Duration>PT8H0M0S</Duration></Task>
          </Tasks>
          <Resources><Resource><UID>0</UID></Resource><Resource><UID>1</UID><Name>Bob, son</Name><Type>1</Type><MaxUnits>1</MaxUnits><StandardRate>25</StandardRate></Resource></Resources>
          <Assignments><Assignment><UID>1</UID><TaskUID>11</TaskUID><ResourceUID>1</ResourceUID><Units>1</Units></Assignment>
            <Assignment><UID>2</UID><TaskUID>12</TaskUID><ResourceUID>-65535</ResourceUID><Units>1</Units></Assignment></Assignments>
        </Project>"#;
        let (p, notes) = read(file.as_bytes()).unwrap();
        assert_eq!(notes, ["1 inactive task", "1 link that is not between two tasks here"]);
        assert_eq!((p.name.as_str(), p.currency.as_str(), p.tasks.len(), p.groups.len()), ("job", "$", 4, 1));
        assert_eq!(p.calendars.len(), 2, "one for the job and one for the elapsed task, not Bob's");
        assert_eq!(p.links.len(), 2, "from both tasks in the group");
        let s = engine::schedule(&p).unwrap();
        let ends = |i: usize| s.tasks[&p.tasks[i].id].finish.format("%d %H:%M").to_string();
        assert_eq!(ends(0), "07 17:00", "the 6th is a holiday");
        assert_eq!(ends(2), "09 17:00");
        assert_eq!(s.tasks[&p.tasks[3].id].start.format("%d").to_string(), "20");
        assert_eq!((p.resources[0].name.as_str(), p.resources[0].rate), ("Bob son", 200.0));
        assert_eq!(p.tasks[0].resources.len(), 1);

        for bad in ["", "hello", "<a/>", "<Project></Project>", "<Project><Tasks/></Project>"] {
            assert!(read(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn damaged_files_never_crash() {
        let p = rich();
        let (text, _) = write(&p, &engine::schedule(&p).unwrap());
        let mut random = crate::text::tests::Random(5);
        let numbers = ["-1", "99999999999999999999", "", "x", "NaN", "2027-13-45T99:00:00", "PT-5H", "P", "é"];
        for _ in 0..150 {
            let mut lines: Vec<String> = text.lines().map(Into::into).collect();
            for _ in 0..30 {
                let line = random.below(lines.len());
                if let (Some(a), Some(b)) = (lines[line].find('>'), lines[line].rfind('<'))
                    && a < b
                {
                    lines[line].replace_range(a + 1..b, numbers[random.below(numbers.len())]);
                }
            }
            if let Ok((p, _)) = read(lines.join("\n").as_bytes()) {
                let _ = engine::schedule(&p);
            }
        }
    }
}
