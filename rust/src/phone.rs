//! A web page for a phone, to mark progress on site, and the answers that come back from it.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use engine::{Item, Progress, Project, Schedule, Task};
use serde::{Deserialize, Serialize};

use crate::merge::{Review, compare};
use crate::people::show_resources;
use crate::progress::work_time;
use crate::text::DATE;

const FORMAT: &str = "open-project-progress";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Done {
    percent: u8,
    started: Option<NaiveDate>,
    finished: Option<NaiveDate>,
}

impl Done {
    fn of(p: Progress) -> Self {
        Done { percent: p.percent, started: p.started.map(|t| t.date()), finished: p.finished.map(|t| t.date()) }
    }
    fn makes_sense(self) -> bool {
        let order = self.started.zip(self.finished).is_none_or(|(a, b)| a <= b);
        let years = [self.started, self.finished].iter().flatten().all(|d| (1950..=2200).contains(&chrono::Datelike::year(d)));
        order
            && years
            && self.percent <= 100
            && (self.percent == 100) == self.finished.is_some()
            && (self.started.is_some() || self.percent == 0)
    }
    /// Keeps the times of day in `old` on the days that are the same.
    fn progress(self, project: &Project, task: &Task, old: Progress) -> Progress {
        let time = |date: Option<NaiveDate>, old: Option<engine::Time>, finish| {
            let date = date?;
            Some(old.filter(|t| t.date() == date).unwrap_or_else(|| work_time(project, task, date, finish)))
        };
        let started = time(self.started, old.started, false);
        let finished = time(self.finished, old.finished, true);
        Progress { percent: self.percent, started, finished: finished.max(started.filter(|_| finished.is_some())) }
    }
}

#[derive(Serialize)]
struct TaskOut<'a> {
    id: u64,
    name: &'a str,
    group: &'a str,
    who: String,
    start: NaiveDate,
    finish: NaiveDate,
    #[serde(flatten)]
    done: Done,
}

#[derive(Serialize)]
struct Out<'a> {
    job: &'a str,
    /// Tells pages apart, so that a phone does not mix up their answers. Text, as
    /// JavaScript rounds big numbers.
    made: String,
    day: NaiveDate,
    tasks: Vec<TaskOut<'a>>,
}

pub fn page(project: &Project, schedule: &Schedule) -> Result<String, String> {
    let groups: HashMap<_, _> = project.groups.iter().map(|g| (g.id, g.name.as_str())).collect();
    let tasks = project.lines().into_iter().filter_map(|l| if let Item::Task(id) = l.item { Some(id) } else { None });
    let by_id: HashMap<_, _> = project.tasks.iter().map(|t| (t.id, t)).collect();
    let mut tasks: Vec<TaskOut> = tasks
        .filter_map(|id| {
            let (task, dates) = (by_id.get(&id)?, schedule.tasks.get(&id)?);
            Some(TaskOut {
                id: id.0,
                name: &task.name,
                group: task.group.and_then(|g| groups.get(&g).copied()).unwrap_or_default(),
                who: show_resources(project, task),
                start: dates.start.date(),
                finish: dates.finish.date(),
                done: Done::of(task.progress),
            })
        })
        .collect();
    tasks.sort_by_key(|t| t.start);
    let made = std::time::SystemTime::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos()).to_string();
    let out = Out { job: &project.name, made, day: chrono::Local::now().date_naive(), tasks };
    // A task called "</script>" must not end the page early.
    let data = serde_json::to_string(&out).map_err(|e| e.to_string())?.replace('<', "\\u003c");
    Ok(include_str!("phone.html").replacen("/*DATA*/", &data, 1))
}

#[derive(Deserialize)]
struct In {
    format: String,
    version: u32,
    #[serde(default)]
    by: String,
    day: NaiveDate,
    tasks: Vec<TaskIn>,
}

#[derive(Deserialize)]
struct TaskIn {
    id: u64,
    name: String,
    was: Done,
    now: Done,
    #[serde(default)]
    note: String,
}

/// Compares what a phone sent back with the project as it is now.
pub fn read(mine: &Project, bytes: &[u8]) -> Result<Review, String> {
    let answers: In =
        serde_json::from_slice(bytes).map_err(|_| "it is not an answer from the phone page, or it is damaged")?;
    if answers.format != FORMAT {
        return Err("it is not an answer from the phone page".into());
    }
    if answers.version > 1 {
        return Err("it was made by a newer version of Open Project".into());
    }
    let (mut base, mut theirs, mut skipped) = (mine.clone(), mine.clone(), vec![]);
    let places: HashMap<u64, usize> = mine.tasks.iter().enumerate().map(|(i, t)| (t.id.0, i)).collect();
    let mut seen = HashSet::new();
    let by = answers.by.trim();
    for a in answers.tasks {
        let Some(at) = places.get(&a.id).copied().filter(|_| a.now.makes_sense() && seen.insert(a.id)) else {
            skipped.push(a.name);
            continue;
        };
        let task = &mine.tasks[at];
        base.tasks[at].progress = a.was.progress(mine, task, task.progress);
        if a.now != a.was {
            theirs.tasks[at].progress = a.now.progress(mine, task, base.tasks[at].progress);
        }
        let who = if by.is_empty() { "Site" } else { by };
        let note = format!("{} {who}: {}", answers.day.format(DATE), a.note.trim());
        // The same answers may be brought in twice.
        if !a.note.trim().is_empty() && !task.notes.contains(&note) {
            let gap = if task.notes.is_empty() { "" } else { "\n" };
            theirs.tasks[at].notes = format!("{}{gap}{note}", task.notes);
        }
    }
    let from = if by.is_empty() { "the phone".into() } else { format!("{by}'s phone") };
    let mut review = compare(&base, mine, &theirs, from);
    if !skipped.is_empty() {
        review.warning = Some(format!("Not used, as these tasks are gone or their dates make no sense: {}", skipped.join(", ")));
    }
    Ok(review)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files;

    #[test]
    fn progress_comes_back_from_a_phone() {
        let mut mine = files::big_example().unwrap();
        mine.tasks[0].name = "</script><b>".into();
        let page = page(&mine, &engine::schedule(&mine).unwrap()).unwrap();
        assert_eq!(page.matches("</script>").count(), 2, "names cannot break the page");
        assert!(!page.contains("/*DATA*/"));

        let (a, b) = (mine.tasks[1].id.0, mine.tasks[2].id.0);
        let none = r#"{"percent":0,"started":null,"finished":null}"#;
        let answer = format!(
            r#"{{"format":"{FORMAT}","version":1,"by":"Sam","day":"2027-02-05","tasks":[
            {{"id":{a},"name":"A","was":{none},"now":{{"percent":100,"started":"2027-02-01","finished":"2027-02-04"}},"note":"Rain"}},
            {{"id":{b},"name":"B","was":{none},"now":{{"percent":50,"started":"2027-02-05","finished":null}}}},
            {{"id":9999,"name":"Gone","was":{none},"now":{none},"note":"x"}},
            {{"id":{b},"name":"Twice","was":{none},"now":{{"percent":120,"started":null,"finished":null}}}}]}}"#
        );
        // Meanwhile the office has marked one of them too.
        let start = mine.start;
        mine.tasks[2].progress = Progress { percent: 10, started: Some(start), finished: None };
        let review = read(&mine, answer.as_bytes()).unwrap();
        assert!(review.warning.as_ref().unwrap().contains("Gone, Twice"));
        assert_eq!(review.changes.iter().map(|c| c.clash).collect::<Vec<_>>(), [false, false, true]);
        let after = review.apply(&mine).unwrap();
        let p = after.tasks[1].progress;
        assert_eq!((p.percent, p.finished.unwrap().to_string()), (100, "2027-02-04 17:00:00".into()));
        assert_eq!(after.tasks[1].notes, "05/02/2027 Sam: Rain");
        assert_eq!(after.tasks[2].progress.percent, 10, "both changed it, so the office is kept");
        engine::schedule(&after).unwrap();
        let again = read(&after, answer.as_bytes()).unwrap();
        assert!(again.changes.iter().all(|c| c.clash), "nothing new the second time");
        assert!(read(&mine, b"{}").is_err());

        // This one was made by the page itself, in a real browser.
        let house = files::big_example().unwrap();
        let real = read(&house, include_bytes!("../fixtures/phone-answers.json")).unwrap();
        let seen: Vec<&str> = real.changes.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            seen,
            [
                "Notes: 25/12/2026 Sam: Rain <b>all day</b> (was nothing)",
                "Progress: 50% done, started 25/12/2026 (was not started)",
                "Progress: finished 25/12/2026 (was not started)",
            ]
        );
    }
}
