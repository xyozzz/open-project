//! Turns what people type into the task list into project data, and back.

use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use engine::{CalendarId, Error, LagOn, Link, LinkKind, Project, TaskId};

pub const DATE: &str = "%d/%m/%Y";

pub fn read_date(text: &str) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(text.trim(), DATE).ok()?;
    (1950..=2200).contains(&date.year()).then_some(date)
}

/// How many minutes a typed day or week stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Units {
    day: u32,
    week: u32,
}

impl Units {
    pub const ELAPSED: Units = Units { day: 1440, week: 7 * 1440 };

    /// `None` means the project's default calendar.
    pub fn of(project: &Project, calendar: Option<CalendarId>) -> Self {
        let Some(c) = project.calendar(calendar) else {
            return Units { day: 480, week: 5 * 480 };
        };
        let day = c.day_minutes.max(1);
        let days = c.week.iter().filter(|shifts| !shifts.is_empty()).count() as u32;
        Units { day, week: day.saturating_mul(days.max(1)) }
    }

    pub fn day(self) -> u32 {
        self.day
    }
}

/// Reads "5", "5d", "2 weeks" or "1d 4h". A number alone is days.
pub fn read_duration(text: &str, units: Units) -> Option<u32> {
    let mut rest = text.trim();
    if let Ok(days) = rest.parse::<f64>() {
        return minutes(days * units.day as f64);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total = 0.0;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let number: f64 = rest[..end].parse().ok()?;
        rest = rest[end..].trim_start();
        let end = rest.find(|c: char| !c.is_alphabetic()).unwrap_or(rest.len());
        let unit = match rest[..end].to_lowercase().as_str() {
            "w" | "wk" | "wks" | "week" | "weeks" => units.week,
            "d" | "day" | "days" => units.day,
            "h" | "hr" | "hrs" | "hour" | "hours" => 60,
            "m" | "min" | "mins" | "minute" | "minutes" => 1,
            _ => return None,
        };
        total += number * unit as f64;
        rest = rest[end..].trim_start();
    }
    minutes(total)
}

fn minutes(value: f64) -> Option<u32> {
    let value = value.round();
    (0.0..=i32::MAX as f64).contains(&value).then_some(value as u32)
}

pub fn show_duration(minutes: i64, units: Units) -> String {
    let day = units.day as i64;
    let left = minutes.abs();
    let parts = [(left / day, "d"), (left % day / 60, "h"), (left % day % 60, "m")];
    let parts: Vec<String> =
        parts.iter().filter(|(n, _)| *n > 0).map(|(n, unit)| format!("{n}{unit}")).collect();
    match (parts.is_empty(), minutes < 0) {
        (true, _) => "0d".into(),
        (false, true) => format!("-{}", parts.join(" ")),
        (false, false) => parts.join(" "),
    }
}

const KINDS: [(&str, LinkKind); 4] = [
    ("FS", LinkKind::FinishToStart),
    ("SS", LinkKind::StartToStart),
    ("FF", LinkKind::FinishToFinish),
    ("SF", LinkKind::StartToFinish),
];

fn lag_units(project: &Project, link: &Link) -> Units {
    let calendar_of = |id| project.tasks.iter().find(|t| t.id == id).and_then(|t| t.calendar);
    match link.lag_on {
        LagOn::Elapsed => Units::ELAPSED,
        LagOn::Calendar(id) => Units::of(project, Some(id)),
        LagOn::Predecessor => Units::of(project, calendar_of(link.from)),
        LagOn::Successor => Units::of(project, calendar_of(link.to)),
    }
}

/// The places in the task list that each link joins.
pub fn link_tasks(project: &Project) -> Vec<Option<(usize, usize)>> {
    let places: HashMap<TaskId, usize> =
        project.tasks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    project.links.iter().map(|l| Some((*places.get(&l.from)?, *places.get(&l.to)?))).collect()
}

/// The "After" text of every task, in list order: "2, 3SS+1d". Numbers count tasks, not groups.
pub fn show_links(project: &Project) -> Vec<String> {
    let mut texts = vec![String::new(); project.tasks.len()];
    for (link, places) in project.links.iter().zip(link_tasks(project)) {
        let Some((from, to)) = places else { continue };
        let text = &mut texts[to];
        if !text.is_empty() {
            text.push_str(", ");
        }
        text.push_str(&(from + 1).to_string());
        if link.kind != LinkKind::FinishToStart || link.lag != 0 {
            text.push_str(KINDS.iter().find(|(_, kind)| *kind == link.kind).expect("all listed").0);
        }
        if link.lag != 0 {
            text.push(if link.lag < 0 { '-' } else { '+' });
            text.push_str(&show_duration((link.lag as i64).abs(), lag_units(project, link)));
            if link.lag_on == LagOn::Elapsed {
                text.push_str(" nonstop");
            }
        }
    }
    texts
}

/// Reads the "After" text of a task, given its place among the tasks (from 0).
pub fn read_links(project: &Project, row: usize, text: &str) -> Result<Vec<Link>, String> {
    let to = project.tasks[row].id;
    let mut links: Vec<Link> = vec![];
    for item in text.split([',', ';']).map(str::trim).filter(|item| !item.is_empty()) {
        let wrong = || format!("\"{item}\" is not a link. Try 3, or 3SS, or 3FS+2d");
        let end = item.find(|c: char| !c.is_ascii_digit()).unwrap_or(item.len());
        let number: usize = item[..end].parse().map_err(|_| wrong())?;
        let from = number.checked_sub(1).and_then(|i| project.tasks.get(i));
        let from = from.ok_or(format!("There is no task {number}"))?.id;

        let rest = item[end..].trim().to_lowercase();
        let sign = rest.find(['+', '-']);
        let (kind, lag) = rest.split_at(sign.unwrap_or(rest.len()));
        let kind = match kind.trim() {
            "" => LinkKind::FinishToStart,
            typed => {
                let found = KINDS.iter().find(|(name, _)| name.eq_ignore_ascii_case(typed));
                found.ok_or_else(wrong)?.1
            }
        };
        let mut link = Link::new(from, to, kind);
        // Keep which clock an existing wait runs on, as the text does not show them all.
        if let Some(old) =
            project.links.iter().find(|l| (l.from, l.to, l.kind) == (from, to, kind))
            && old.lag_on != LagOn::Elapsed
        {
            link.lag_on = old.lag_on;
        }
        if !lag.is_empty() {
            let (sign, mut size) = lag.split_at(1);
            if let Some(shorter) = size.strip_suffix("nonstop") {
                size = shorter;
                link.lag_on = LagOn::Elapsed;
            }
            let size = read_duration(size, lag_units(project, &link)).ok_or_else(wrong)? as i32;
            link.lag = if sign == "-" { -size } else { size };
        }
        links.push(link);
    }
    Ok(links)
}

/// The engine's errors talk about IDs, which people never see. This uses names.
pub fn explain(error: &Error, project: &Project) -> String {
    let name = |id: &TaskId| {
        let task = project.tasks.iter().find(|t| t.id == *id);
        format!("\"{}\"", task.map_or("?", |t| t.name.as_str()))
    };
    let calendar = |id: &engine::CalendarId| {
        project.calendar(Some(*id)).map_or("?".into(), |c| format!("\"{}\"", c.name))
    };
    match error {
        Error::NoWorkingTime(c) => format!("The calendar {} would have no working time", calendar(c)),
        Error::BadShifts(c) => format!("The hours in the calendar {} overlap", calendar(c)),
        Error::SelfLink(t) => format!("{} cannot come after itself", name(t)),
        Error::DuplicateLink(a, b) => {
            format!("{} is listed twice as coming before {}", name(a), name(b))
        }
        Error::Loop(tasks) => {
            // A long loop would fill the window.
            let mut names: Vec<String> = tasks.iter().take(6).map(name).collect();
            if tasks.len() > 6 {
                names.push("…".into());
            }
            names.push(name(&tasks[0]));
            format!("These tasks would wait for each other forever: {}", names.join(", then "))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
pub mod tests {
    use engine::Task;

    use super::*;

    /// Repeatable random numbers, so that a failure can be run again.
    pub struct Random(pub u64);
    impl Random {
        pub fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }
    }

    const DAY: Units = Units { day: 480, week: 2400 };

    #[test]
    fn dates() {
        assert_eq!(read_date(" 5/1/2026 "), NaiveDate::from_ymd_opt(2026, 1, 5));
        for bad in ["", "31/02/2026", "5/1/26", "2026-01-05", "tomorrow"] {
            assert_eq!(read_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn durations() {
        for (text, minutes) in [
            ("5", 2400),
            ("0", 0),
            ("2.5", 1200),
            (" 5 days ", 2400),
            ("2W", 4800),
            ("1d 4h", 720),
            ("1d4h30m", 750),
            ("90 mins", 90),
        ] {
            assert_eq!(read_duration(text, DAY), Some(minutes), "{text}");
        }
        for bad in
            ["", "-1", "d", "5x", "1d 4", "1.2.3d", "nan", "inf", "1e99", "99999999999d", "5é", "é"]
        {
            assert_eq!(read_duration(bad, DAY), None, "{bad}");
        }
        for m in 0..3000 {
            assert_eq!(read_duration(&show_duration(m, DAY), DAY), Some(m as u32));
        }
        assert_eq!(show_duration(-720, DAY), "-1d 4h");
    }

    fn project() -> Project {
        let mut p = crate::example();
        p.links.clear();
        p.tasks.insert(0, Task::new(TaskId(99), "Moved to the top", 480));
        p
    }

    #[test]
    fn links_read_back_the_same() {
        let mut p = project();
        for (typed, shown) in [
            ("", ""),
            ("1", "1"),
            ("1fs", "1"),
            ("1, 2 ss + 1d 4h;3FF-2", "1, 2SS+1d 4h, 3FF-2d"),
            ("2+1w", "2FS+5d"),
            ("2SF+3d nonstop", "2SF+3d nonstop"),
            ("1FS, 1FF", "1, 1FF"),
        ] {
            p.links = read_links(&p, 4, typed).unwrap();
            assert_eq!(show_links(&p)[4], shown);
            assert_eq!(read_links(&p, 4, shown).unwrap(), p.links, "{shown}");
        }
        // Row 1 is task 99: rows are what people see, IDs are what is stored.
        assert_eq!(p.links[0].from, TaskId(99));

        for (bad, why) in [
            ("8", "no task 8"),
            ("0", "no task 0"),
            ("99999999999999999999999", "not a link"),
            ("Roof", "not a link"),
            ("1XX", "not a link"),
            ("1+", "not a link"),
            ("1+2x", "not a link"),
            ("1é", "not a link"),
        ] {
            let error = read_links(&p, 4, bad).unwrap_err();
            assert!(error.contains(why), "{bad}: {error}");
        }
    }

    #[test]
    fn editing_a_link_keeps_the_clock_its_wait_runs_on() {
        let mut p = project();
        p.links = vec![Link {
            lag: 480,
            lag_on: LagOn::Predecessor,
            ..Link::new(TaskId(1), TaskId(2), LinkKind::FinishToStart)
        }];
        assert_eq!(read_links(&p, 2, "2FS+2d").unwrap()[0].lag_on, LagOn::Predecessor);
    }
}
