//! Swapping the task list with spreadsheets, as CSV files.

use std::collections::HashMap;

use engine::{Constraint, Group, GroupId, Item, Line, Progress, Project, Task, TaskId};

use crate::app::App;
use crate::list::Col;
use crate::money::read_money;
use crate::people::{read_resources, set_resources};
use crate::text::{Units, read_date, read_duration, read_links};

const NUMBER: &str = "No";

fn quoted(text: &str) -> String {
    let plain = !text.contains([',', '"', '\n', '\r', ';']) && !text.starts_with(' ');
    if plain { text.into() } else { format!("\"{}\"", text.replace('"', "\"\"")) }
}

/// Splits a file into rows of cells. The separator is whichever the first line has most of.
fn cells(text: &str) -> Vec<Vec<String>> {
    let first = text.lines().next().unwrap_or_default();
    let count = |c: &char| first.matches(*c).count();
    let separator = [',', ';', '\t'].into_iter().rev().max_by_key(count).unwrap_or(',');
    let (mut rows, mut row, mut cell) = (vec![], vec![], String::new());
    let mut quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quotes && chars.peek() == Some(&'"') => cell.extend(chars.next()),
            '"' if quotes || cell.trim().is_empty() => {
                if !quotes {
                    cell.clear();
                }
                quotes = !quotes;
            }
            c if quotes => cell.push(c),
            c if c == separator => row.push(std::mem::take(&mut cell)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    row.push(cell);
    rows.push(row);
    rows.retain(|r| r.iter().any(|c| !c.trim().is_empty()));
    rows
}

/// The column that a title in a spreadsheet stands for.
fn column(title: &str) -> Option<Col> {
    Some(match title.trim().to_lowercase().trim_start_matches('\u{FEFF}') {
        "task" | "name" | "task name" | "activity" | "activity name" | "title" | "description" => Col::Name,
        "duration" | "days" | "length" | "original duration" => Col::Duration,
        "start" | "start date" => Col::Start,
        "finish" | "finish date" | "end" | "end date" => Col::Finish,
        "comes after" | "predecessors" | "after" | "depends on" => Col::After,
        "calendar" => Col::Calendar,
        "deadline" => Col::Deadline,
        "done" | "% complete" | "percent complete" | "progress" => Col::Done,
        "started" | "actual start" => Col::Started,
        "finished" | "actual finish" => Col::Finished,
        "who and what" | "resources" | "resource names" | "resource" => Col::Who,
        "extra cost" | "fixed cost" => Col::Extra,
        "spent" | "actual cost" => Col::Spent,
        // Worked out by the app, so there is nothing to read.
        "cost" => Col::Cost,
        "spare time" => Col::Spare,
        "late by" => Col::Slip,
        _ => return None,
    })
}

fn any_date(text: &str) -> Option<chrono::NaiveDate> {
    let day = text.split([' ', 'T']).next()?;
    read_date(day).or_else(|| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok())
}

/// Returns the job and what was not understood.
pub fn read(text: &str, name: &str) -> Result<(Project, Vec<String>), String> {
    let mut rows = cells(text).into_iter();
    let titles = rows.next().ok_or("it is empty")?;
    let columns: Vec<Option<Col>> = titles.iter().map(|t| column(t)).collect();
    if !columns.contains(&Some(Col::Name)) {
        return Err("its first line needs titles, with one called Task".into());
    }
    let is_number = |t: &String| ["no", "#", "id", "wbs", "number"].contains(&t.trim().trim_start_matches('\u{FEFF}').to_lowercase().as_str());
    let number_column = titles.iter().position(is_number);
    let mut notes: Vec<String> = vec![];
    let unknown: Vec<&str> = titles
        .iter()
        .enumerate()
        .filter(|(i, t)| columns[*i].is_none() && Some(*i) != number_column && !t.trim().is_empty())
        .map(|(_, t)| t.trim())
        .collect();
    if !unknown.is_empty() {
        notes.push(format!("the columns {}", unknown.join(", ")));
    }
    let rows: Vec<Vec<String>> = rows.collect();
    let cell = |row: &[String], col: Col| -> String {
        let at = columns.iter().position(|c| *c == Some(col));
        at.and_then(|at| row.get(at)).map(|c| c.to_owned()).unwrap_or_default()
    };
    let first = rows.iter().filter_map(|r| any_date(cell(r, Col::Start).trim())).min();
    let today = chrono::Local::now().date_naive();
    let mut p = crate::blank(name, first.unwrap_or(today));

    // Spaces before a name say how deep it is. A line with deeper ones under it is a group.
    let indents: Vec<usize> = rows
        .iter()
        .map(|r| cell(r, Col::Name))
        .map(|n| n.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 2 } else { 1 }).sum())
        .collect();
    let mut open: Vec<usize> = vec![];
    let mut lines = vec![];
    let mut numbers: HashMap<String, usize> = HashMap::new();
    let mut tasks: Vec<(usize, usize)> = vec![];
    let mut nameless = 0;
    for (i, row) in rows.iter().enumerate() {
        let name = cell(row, Col::Name).trim().to_owned();
        if name.is_empty() {
            nameless += 1;
            continue;
        }
        while open.last().is_some_and(|o| *o >= indents[i]) {
            open.pop();
        }
        let id = i as u64 + 1;
        let depth = open.len();
        if indents.get(i + 1).is_some_and(|next| *next > indents[i]) {
            lines.push(Line { item: Item::Group(GroupId(id)), depth });
            p.groups.push(Group { id: GroupId(id), name, parent: None });
            open.push(indents[i]);
            continue;
        }
        lines.push(Line { item: Item::Task(TaskId(id)), depth });
        let typed = number_column.and_then(|c| row.get(c)).map(|t| t.trim().to_owned()).unwrap_or_default();
        numbers.insert(typed, p.tasks.len());
        tasks.push((p.tasks.len(), i));
        p.tasks.push(Task::new(TaskId(id), name, Units::of(&p, None).day()));
    }
    if nameless > 0 {
        notes.push(format!("{nameless} lines without a name"));
    }

    let mut wrong: Vec<String> = vec![];
    for (place, i) in tasks {
        let row = &rows[i];
        for col in columns.iter().flatten().copied() {
            let text = cell(row, col);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let units = Units::of(&p, None);
            let ok = match col {
                Col::Duration => read_duration(text, units).map(|d| p.tasks[place].duration = d).is_some(),
                Col::Start => {
                    // The links decide the date, if there are any.
                    let waits = !cell(row, Col::After).trim().is_empty() || !cell(row, Col::Started).trim().is_empty();
                    any_date(text)
                        .map(|d| {
                            if !waits && d > p.start.date() {
                                p.tasks[place].constraint = Constraint::StartNoEarlier(d.and_time(Default::default()));
                            }
                        })
                        .is_some()
                }
                Col::Finish => {
                    // Only needed when there is no length.
                    let length = cell(row, Col::Duration);
                    match (any_date(cell(row, Col::Start).trim()), any_date(text)) {
                        (Some(from), Some(to)) if length.trim().is_empty() => {
                            let end = to.succ_opt().unwrap_or(to).and_time(Default::default());
                            let work = p.calendar(None).map_or(0, |c| c.work_between(from.and_time(Default::default()), end));
                            p.tasks[place].duration = work.clamp(0, i32::MAX as i64) as u32;
                            true
                        }
                        (_, to) => to.is_some(),
                    }
                }
                Col::After => {
                    // The file's own numbers, which may leave gaps, become places in the list.
                    let own = |item: &str| {
                        let item = item.trim();
                        let end = item.find(|c: char| !c.is_ascii_digit()).unwrap_or(item.len());
                        let place = numbers.get(&item[..end]).map_or(item[..end].to_owned(), |p| (p + 1).to_string());
                        format!("{place}{}", &item[end..])
                    };
                    let text: Vec<String> = text.split([',', ';']).map(own).collect();
                    read_links(&p, place, &text.join(",")).map(|links| p.links.extend(links)).is_ok()
                }
                Col::Calendar => {
                    let known = p.calendars.iter().find(|(_, c)| c.name.eq_ignore_ascii_case(text)).map(|c| c.0);
                    p.tasks[place].calendar = known;
                    known.is_some()
                }
                Col::Deadline => {
                    p.tasks[place].deadline = any_date(text).and_then(|d| d.and_hms_opt(23, 59, 0));
                    p.tasks[place].deadline.is_some()
                }
                Col::Done => {
                    let n = text.trim_end_matches('%').trim().parse::<f64>().ok().filter(|n| (0.0..=100.0).contains(n));
                    p.tasks[place].progress.percent = n.unwrap_or(0.0) as u8;
                    n.is_some()
                }
                Col::Started | Col::Finished => {
                    let shifts = |d| p.calendar(None).map_or(vec![], |c| c.shifts_on(d).to_vec());
                    let time = any_date(text).map(|d| {
                        let minute = match col {
                            Col::Started => shifts(d).first().map_or(480, |s| s.start),
                            _ => shifts(d).last().map_or(1020, |s| s.end),
                        };
                        d.and_time(Default::default()) + chrono::TimeDelta::minutes(minute as i64)
                    });
                    let progress = &mut p.tasks[place].progress;
                    *(if col == Col::Started { &mut progress.started } else { &mut progress.finished }) = time;
                    time.is_some()
                }
                Col::Who => read_resources(&p, text).map(|w| set_resources(&mut p, place, w)).is_ok(),
                Col::Extra => read_money(&p, text).map(|n| p.tasks[place].cost = n).is_some(),
                Col::Spent => read_money(&p, text).map(|n| p.tasks[place].spent = Some(n)).is_some(),
                _ => true,
            };
            if !ok {
                wrong.push(format!("\"{text}\""));
            }
        }
        // Progress has to make sense as a whole.
        let progress = &mut p.tasks[place].progress;
        let (start, finish) = (progress.started, progress.finished);
        *progress = match (progress.percent, start, finish) {
            (_, Some(a), Some(b)) if a <= b => Progress { percent: 100, ..*progress },
            (percent, Some(_), _) => Progress { percent: percent.min(99), started: start, finished: None },
            _ => Progress::default(),
        };
    }
    if !wrong.is_empty() {
        let more = if wrong.len() > 5 { format!(" and {} more", wrong.len() - 5) } else { String::new() };
        wrong.truncate(5);
        notes.push(format!("the cells {}{more}", wrong.join(", ")));
    }
    p.set_lines(&lines);
    Ok((p, notes))
}

impl App {
    /// The lines and columns on show.
    pub fn csv(&self) -> String {
        let columns = self.columns();
        let titles = columns.iter().map(|c| c.title(&self.project));
        let titles: Vec<String> = std::iter::once(NUMBER.to_owned()).chain(titles).map(|t| quoted(&t)).collect();
        // The first mark tells Excel that the letters are Unicode.
        let mut text = format!("\u{FEFF}{}\r\n", titles.join(","));
        for (r, row) in self.rows.iter().enumerate() {
            let mut line = vec![row.task.map(|t| (t + 1).to_string()).unwrap_or_default()];
            for col in &columns {
                let indent = if *col == Col::Name { "  ".repeat(row.depth) } else { String::new() };
                line.push(quoted(&(indent + &self.cell_text(r, *col))));
            }
            text += &line.join(",");
            text += "\r\n";
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{menu, start};
    use crate::files::tests::TempDir;

    #[test]
    fn the_list_goes_to_a_spreadsheet_and_back() {
        let dir = TempDir::new("sheet");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        let app = h.state_mut();
        app.edit(|p| p.tasks[2].name = "Frame, \"big\"; done\nfast".into()).unwrap();
        app.select(1, Col::Name);
        app.anchor = 2;
        app.new_group();
        app.finish_edit();
        app.settings.hidden.retain(|h| *h != Col::Who.key());
        let text = app.csv();
        let (p, notes) = read(&text, "Back").unwrap();
        assert_eq!(notes, Vec::<String>::new());
        let (old, new) = (app.result.as_ref().unwrap(), engine::schedule(&p).unwrap());
        assert_eq!(p.tasks.len(), 6);
        assert_eq!((p.groups.len(), p.lines()[2].depth, p.lines()[4].depth), (1, 1, 0));
        for (a, b) in app.project.tasks.iter().zip(&p.tasks) {
            assert_eq!((&a.name, a.duration), (&b.name, b.duration));
            assert_eq!(old.tasks[&a.id].finish, new.tasks[&b.id].finish, "{}", a.name);
            assert_eq!(crate::people::show_resources(&app.project, a), crate::people::show_resources(&p, b));
        }
    }

    #[test]
    fn a_spreadsheet_made_by_someone_else() {
        let text = "ID;Task Name;Start Date;Finish Date;Predecessors;% complete;Colour\n\
            10;Dig;2027-01-04;2027-01-05;;100%;red\n\
            20;\"Pour; wait\";06/01/2027;08/01/2027;10;;blue\n\n\
            30;Build;soon;;20FS+1d;;\n;;;;;;x\n";
        let (p, notes) = read(text, "Job").unwrap();
        assert_eq!(notes, ["the columns Colour", "1 lines without a name", "the cells \"soon\""]);
        assert_eq!(p.tasks.iter().map(|t| t.duration / 480).collect::<Vec<_>>(), [2, 3, 1]);
        assert_eq!(p.tasks[1].name, "Pour; wait");
        assert_eq!(p.links.len(), 2);
        assert_eq!(p.links[1].lag, 480);
        assert!(read("", "x").is_err() && read("a,b\n1,2", "x").is_err());
    }
}
