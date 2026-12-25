//! Working together: finds what a colleague changed in their copy, and brings in what you want.
//!
//! Each shared copy remembers the job as it was when it was shared. Comparing both sides with
//! that shows who changed what. Projects are compared as JSON, so new kinds of details
//! are included without more work here.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use eframe::egui;
use engine::{CalendarId, GroupId, Item, LagOn, Progress, Project, ResourceId, Shared, TagId, Task, TaskId};
use serde_json::{Map, Value};

use crate::app::App;
use crate::files;
use crate::list::constraint_help;
use crate::money::show_money;
use crate::people::show_resources;
use crate::text::{DATE, Units, show_duration};

/// How many shared versions a project remembers.
const REMEMBERED: usize = 6;
/// Compared one detail at a time.
const DETAILED: [&str; 4] = ["resources", "tags", "groups", "tasks"];
/// Compared as a whole. Links come after the tasks they join.
const WHOLE: [&str; 4] = ["calendars", "links", "baselines", "views"];
const TOP: [(&str, &str); 8] = [
    ("name", "Name of the job"),
    ("start", "Start of the job"),
    ("required_finish", "Date the job must finish by"),
    ("default_calendar", "Main calendar"),
    ("progress_date", "Progress date"),
    ("currency", "Money sign"),
    ("guess", "Usual guess for risk"),
    ("model", "Building model"),
];

#[derive(Clone, Debug, PartialEq)]
enum Edit {
    Top(&'static str, Value),
    Set { list: &'static str, key: String, field: String, value: Value },
    /// Adds a whole entry, or replaces it.
    Put { list: &'static str, value: Value },
    Remove { list: &'static str, key: String },
    Order,
}

#[derive(Debug)]
pub struct Change {
    /// What it is about, such as the name of a task.
    pub about: String,
    pub text: String,
    /// Both sides changed the same thing.
    pub clash: bool,
    pub take: bool,
    edit: Edit,
}

/// Changes waiting for a yes or no.
pub struct Review {
    pub from: String,
    pub changes: Vec<Change>,
    /// Goes with a change in the list, such as the links of a new task.
    quiet: Vec<Edit>,
    pub warning: Option<String>,
    order: Vec<Item>,
    shared: Vec<Arc<Shared>>,
}

fn key(list: &str, v: &Value) -> String {
    match list {
        "calendars" => v[0].to_string(),
        "links" => format!("{} {} {}", v["from"], v["to"], v["kind"]),
        "baselines" | "views" => v["name"].to_string(),
        _ => v["id"].to_string(),
    }
}

fn plain(project: &Project) -> Value {
    let project = Project { shared: vec![], ..project.clone() };
    serde_json::to_value(project).unwrap_or_default()
}

fn entries<'a>(project: &'a Value, list: &'static str) -> Vec<(String, &'a Value)> {
    let all = project[list].as_array().map(Vec::as_slice).unwrap_or_default();
    all.iter().map(|v| (key(list, v), v)).collect()
}

fn order(project: &Project) -> Vec<Item> {
    project.lines().iter().map(|l| l.item).collect()
}

/// The first list, with what only the second has put after the same neighbour as there.
fn weave(first: &[Item], second: &[Item]) -> Vec<Item> {
    let known: HashSet<&Item> = first.iter().collect();
    let mut after: HashMap<Option<Item>, Vec<Item>> = HashMap::new();
    let mut neighbour = None;
    for item in second {
        if known.contains(item) {
            neighbour = Some(*item);
        } else {
            after.entry(neighbour).or_default().push(*item);
        }
    }
    let mut out = after.remove(&None).unwrap_or_default();
    for item in first {
        out.push(*item);
        out.extend(after.remove(&Some(*item)).unwrap_or_default());
    }
    out
}

/// Two people who each add a task give it the same number. Theirs get new ones here.
fn renumber(base: &Project, mine: &Project, theirs: &mut Project) {
    /// Pairs of old and new numbers. `same` says that both are really the same thing.
    fn changes(
        [base, mine, theirs]: [Vec<(u64, &str)>; 3],
    ) -> HashMap<u64, u64> {
        let old: HashSet<u64> = base.iter().map(|b| b.0).collect();
        let names: HashMap<u64, &str> = mine.iter().copied().collect();
        let mut last = [&base, &mine, &theirs].into_iter().flatten().map(|x| x.0).max().unwrap_or(0);
        let mut new = HashMap::new();
        for (id, name) in theirs {
            // The same number and name was brought in before.
            if !old.contains(&id) && names.get(&id).is_some_and(|n| *n != name) {
                last = last.saturating_add(1);
                new.insert(id, last);
            }
        }
        new
    }
    let all = [base, mine, &*theirs];
    let tasks = changes(all.map(|p| p.tasks.iter().map(|t| (t.id.0, t.name.as_str())).collect()));
    let groups = changes(all.map(|p| p.groups.iter().map(|t| (t.id.0, t.name.as_str())).collect()));
    let people = changes(all.map(|p| p.resources.iter().map(|t| (t.id.0, t.name.as_str())).collect()));
    let tags = changes(all.map(|p| p.tags.iter().map(|t| (t.id.0, t.name.as_str())).collect()));
    let calendars = changes(all.map(|p| p.calendars.iter().map(|(id, c)| (id.0, c.name.as_str())).collect()));
    let swap = |map: &HashMap<u64, u64>, id: &mut u64| {
        if let Some(new) = map.get(id) {
            *id = *new;
        }
    };
    let task = |id: &mut TaskId| swap(&tasks, &mut id.0);
    let group = |id: &mut GroupId| swap(&groups, &mut id.0);
    let person = |id: &mut ResourceId| swap(&people, &mut id.0);
    let tag = |id: &mut TagId| swap(&tags, &mut id.0);
    let calendar = |id: &mut CalendarId| swap(&calendars, &mut id.0);

    calendar(&mut theirs.default_calendar);
    theirs.calendars.iter_mut().for_each(|(id, _)| calendar(id));
    theirs.resources.iter_mut().for_each(|r| person(&mut r.id));
    theirs.tags.iter_mut().for_each(|t| tag(&mut t.id));
    for g in &mut theirs.groups {
        group(&mut g.id);
        g.parent.iter_mut().for_each(group);
    }
    for t in &mut theirs.tasks {
        task(&mut t.id);
        t.group.iter_mut().for_each(group);
        t.calendar.iter_mut().for_each(calendar);
        t.resources.iter_mut().for_each(|a| person(&mut a.resource));
        t.tags.iter_mut().for_each(|(id, _)| tag(id));
    }
    for l in &mut theirs.links {
        task(&mut l.from);
        task(&mut l.to);
        if let LagOn::Calendar(id) = &mut l.lag_on {
            calendar(id);
        }
    }
    for item in &mut theirs.outline {
        match item {
            Item::Task(id) => task(id),
            Item::Group(id) => group(id),
        }
    }
    for b in &mut theirs.baselines {
        b.tasks.iter_mut().for_each(|t| task(&mut t.0));
        b.costs.iter_mut().for_each(|t| task(&mut t.0));
    }
    for v in &mut theirs.views {
        v.settings.tags.iter_mut().for_each(|(id, _)| tag(id));
        v.settings.colour_by.iter_mut().for_each(tag);
    }
}

fn show_progress(p: Progress) -> String {
    match (p.started, p.finished) {
        (_, Some(end)) => format!("finished {}", end.format(DATE)),
        (Some(start), _) => format!("{}% done, started {}", p.percent, start.format(DATE)),
        _ => "not started".into(),
    }
}

/// One detail of a task in words, if that can be short.
fn say(project: &Project, task: &Task, field: &str) -> Option<String> {
    let units = Units::of(project, task.calendar);
    let long = |n: u32| show_duration(n as i64, units);
    let text = match field {
        "name" => task.name.clone(),
        "duration" => long(task.duration),
        "group" => {
            let group = project.groups.iter().find(|g| Some(g.id) == task.group);
            group.map_or("no group".into(), |g| g.name.clone())
        }
        "calendar" if task.calendar.is_none() => "the main one".into(),
        "calendar" => project.calendar(task.calendar)?.name.clone(),
        "constraint" => constraint_help(task.constraint).unwrap_or_default(),
        "deadline" => task.deadline.map(|d| d.format(DATE).to_string()).unwrap_or_default(),
        "progress" => show_progress(task.progress),
        "resources" => show_resources(project, task),
        "cost" => show_money(project, task.cost),
        "spent" => task.spent.map(|n| show_money(project, n)).unwrap_or_default(),
        "range" => task.range.map(|(a, b)| format!("{} to {}", long(a), long(b))).unwrap_or_default(),
        "notes" => task.notes.replace('\n', " / "),
        _ => return None,
    };
    let text = if text.is_empty() { "nothing".into() } else { text };
    Some(if text.chars().count() > 60 { text.chars().take(60).chain(['…']).collect() } else { text })
}

fn label(field: &str) -> &str {
    match field {
        "name" => "Name",
        "duration" => "How long",
        "group" | "parent" => "Group",
        "calendar" => "Calendar",
        "constraint" => "Fixed date",
        "deadline" => "Deadline",
        "splits" => "Pauses",
        "tags" => "Labels",
        "progress" => "Progress",
        "resources" => "Who and what",
        "cost" => "Extra cost",
        "spent" => "Spent",
        "range" => "Could take",
        "parts" => "Parts of the building",
        "notes" => "Notes",
        "available" => "How many there are",
        "rate" => "Price",
        "kind" => "Kind",
        "values" => "Choices",
        other => other,
    }
}

/// A simple value in words.
fn show_value(v: &Value) -> Option<String> {
    match v {
        Value::Null => Some("nothing".into()),
        Value::String(s) => {
            let time = s.parse::<engine::Time>();
            Some(time.map_or_else(|_| s.clone(), |t| t.format(DATE).to_string()))
        }
        Value::Number(n) => Some(n.as_f64().map_or_else(|| n.to_string(), |n| n.to_string())),
        _ => None,
    }
}

fn from_to(label: &str, old: Option<String>, new: Option<String>, clash: bool) -> String {
    match (old, new) {
        (Some(old), Some(new)) if clash => format!("{label}: {new} (yours is {old})"),
        (Some(old), Some(new)) => format!("{label}: {new} (was {old})"),
        _ if clash => format!("{label}: changed by both of you"),
        _ => format!("{label}: changed"),
    }
}

/// What `theirs` has that `mine` does not. `base` is the version that both began with.
pub fn compare(base: &Project, mine: &Project, theirs: &Project, from: String) -> Review {
    let mut theirs = theirs.clone();
    renumber(base, mine, &mut theirs);
    let theirs = &theirs;
    let [b, m, t] = [base, mine, theirs].map(plain);
    let tasks_of = |p: &'_ Project| p.tasks.iter().map(|t| t.id.0.to_string()).collect::<HashSet<String>>();
    let (my_tasks, their_tasks) = (tasks_of(mine), tasks_of(theirs));
    fn typed(p: &Project) -> HashMap<String, &Task> {
        p.tasks.iter().map(|t| (t.id.0.to_string(), t)).collect()
    }
    let (my_typed, their_typed) = (typed(mine), typed(theirs));
    let (mut changes, mut quiet) = (vec![], vec![]);

    for (field, label) in TOP {
        let [b, m, t] = [&b, &m, &t].map(|p| &p[field]);
        if t != m && t != b {
            let words = |p: &Project, v: &Value| match field {
                "default_calendar" => Some(p.calendar(None)?.name.clone()),
                _ => show_value(v),
            };
            let clash = m != b;
            let text = from_to(label, words(mine, m), words(theirs, t), clash);
            changes.push(Change { about: "The whole job".into(), text, clash, take: !clash, edit: Edit::Top(field, t.clone()) });
        }
    }

    for list in ["calendars", "resources", "tags", "groups", "tasks", "links", "baselines", "views"] {
        debug_assert!(DETAILED.contains(&list) || WHOLE.contains(&list));
        let [b, m, t] = [&b, &m, &t].map(|p| entries(p, list));
        let [old, my, their] = [&b, &m, &t].map(|e| e.iter().map(|(k, v)| (k.as_str(), *v)).collect::<HashMap<&str, &Value>>());
        let about = |v: &Value, theirs_first: bool| {
            let name = v["name"].as_str().unwrap_or_default();
            let task = |id: &Value| {
                let id = id.to_string();
                let (a, b) = if theirs_first { (&their_typed, &my_typed) } else { (&my_typed, &their_typed) };
                a.get(&id).or(b.get(&id)).map_or("?", |t| t.name.as_str()).to_owned()
            };
            match list {
                "tasks" => name.into(),
                "groups" => format!("Group {name}"),
                "resources" => format!("{name} (people and machines)"),
                "tags" => format!("Label {name}"),
                "calendars" => format!("Calendar {}", v[1]["name"].as_str().unwrap_or_default()),
                "baselines" => format!("Baseline {name}"),
                "views" => format!("View {name}"),
                _ => format!("{}, then {}", task(&v["from"]), task(&v["to"])),
            }
        };
        let mut add = |about: String, text: String, clash: bool, edit: Edit| {
            changes.push(Change { about, text, clash, take: !clash, edit });
        };
        for (id, new) in &t {
            let (was, now) = (old.get(id.as_str()).copied(), my.get(id.as_str()).copied());
            let put = || Edit::Put { list, value: (*new).clone() };
            let Some(now) = now else {
                match was {
                    None if list == "links"
                        && [&new["from"], &new["to"]].iter().any(|e| !my_tasks.contains(&e.to_string())) =>
                    {
                        quiet.push(put()); // belongs to a task that is new too
                    }
                    None => {
                        let text = if list == "links" { "New link" } else { "New" };
                        add(about(new, true), text.into(), false, put());
                    }
                    Some(was) if was != *new && list != "links" => {
                        add(about(new, true), "You deleted this, but they changed it. Put it back?".into(), true, put());
                    }
                    Some(_) => {}
                }
                continue;
            };
            if *new == now || Some(*new) == was {
                continue;
            }
            if WHOLE.contains(&list) {
                let clash = was != Some(now);
                let text = if clash { "Changed by both of you" } else { "Changed" };
                add(about(now, false), text.into(), clash, put());
                continue;
            }
            let none = Map::new();
            let [w, n, x] = [was.unwrap_or(&Value::Null), now, new].map(|v| v.as_object().unwrap_or(&none));
            let fields: Vec<&String> = n.keys().chain(x.keys().filter(|k| !n.contains_key(*k))).collect();
            for field in fields {
                let get = |v: &Map<String, Value>| v.get(field).cloned().unwrap_or_default();
                let (w, n, x) = (get(w), get(n), get(x));
                if x == n || (x == w && was.is_some()) {
                    continue;
                }
                let words = |p, typed: &HashMap<String, &Task>, v: &Value| match list {
                    "tasks" => say(p, typed.get(id)?, field),
                    _ if field == "parent" => None,
                    _ => show_value(v),
                };
                let clash = was.is_none() || n != w;
                let (old, new) = (words(mine, &my_typed, &n), words(theirs, &their_typed, &x));
                let text = from_to(label(field), old, new, clash);
                let edit = Edit::Set { list, key: id.clone(), field: field.clone(), value: x };
                add(about(now, false), text, clash, edit);
            }
        }
        for (id, now) in &m {
            let Some(was) = old.get(id.as_str()) else { continue };
            if their.contains_key(id.as_str()) {
                continue;
            }
            // Links go with the tasks they join.
            let gone = |end: &str| !their_tasks.contains(&now[end].to_string());
            if list == "links" && (gone("from") || gone("to")) {
                continue;
            }
            let clash = was != now;
            let text = if clash { "They deleted this, but you changed it. Delete it?" } else { "Deleted" };
            add(about(now, false), text.into(), clash, Edit::Remove { list, key: id.clone() });
        }
    }

    let [old, my, their] = [base, mine, theirs].map(order);
    let common = |a: &[Item], b: &[Item], c: &[Item]| {
        let (b, c): (HashSet<&Item>, HashSet<&Item>) = (b.iter().collect(), c.iter().collect());
        a.iter().filter(|i| b.contains(i) && c.contains(i)).copied().collect::<Vec<Item>>()
    };
    let (o, n, x) = (common(&old, &my, &their), common(&my, &old, &their), common(&their, &old, &my));
    if x != n && x != o {
        let clash = n != o;
        changes.push(Change {
            about: "The whole job".into(),
            text: "The order of the list: changed".into(),
            clash,
            take: !clash,
            edit: Edit::Order,
        });
    }
    // Changes to the same thing together, with the whole job first.
    changes.sort_by_key(|c| !matches!(c.edit, Edit::Top(..) | Edit::Order));
    Review { from, changes, quiet, warning: None, order: their, shared: theirs.shared.clone() }
}

impl Review {
    /// The project with the ticked changes in it.
    pub fn apply(&self, mine: &Project) -> Result<Project, String> {
        let mut project = plain(mine);
        let mut places: HashMap<(&str, String), usize> = HashMap::new();
        for list in DETAILED.into_iter().chain(WHOLE) {
            if project[list].is_null() {
                project[list] = Value::Array(vec![]);
            }
            places.extend(entries(&project, list).into_iter().enumerate().map(|(i, (k, _))| ((list, k), i)));
        }
        let mut outline = weave(&order(mine), &self.order);
        let mut removed: HashMap<&str, HashSet<usize>> = HashMap::new();
        let ticked = self.changes.iter().filter(|c| c.take).map(|c| &c.edit);
        for edit in ticked.chain(&self.quiet) {
            match edit {
                Edit::Top(field, value) => project[*field] = value.clone(),
                Edit::Set { list, key, field, value } => {
                    let Some(at) = places.get(&(*list, key.clone())) else { continue };
                    let Some(entry) = project[*list][*at].as_object_mut() else { continue };
                    if value.is_null() {
                        entry.remove(field); // back to how it usually is
                    } else {
                        entry.insert(field.clone(), value.clone());
                    }
                }
                Edit::Put { list, value } => match places.get(&(*list, key(list, value))) {
                    Some(at) => project[*list][*at] = value.clone(),
                    None => project[*list].as_array_mut().into_iter().for_each(|a| a.push(value.clone())),
                },
                Edit::Remove { list, key } => {
                    removed.entry(list).or_default().extend(places.get(&(*list, key.clone())));
                }
                Edit::Order => outline = weave(&self.order, &order(mine)),
            }
        }
        for (list, gone) in removed {
            if let Some(all) = project[list].as_array_mut() {
                let mut at = 0..;
                all.retain(|_| at.next().is_none_or(|i| !gone.contains(&i)));
            }
        }
        for (field, _) in TOP {
            if project[field].is_null() {
                project.as_object_mut().map(|p| p.remove(field));
            }
        }
        let mut project: Project = serde_json::from_value(project).map_err(|e| e.to_string())?;
        project.outline = outline;
        repair(&mut project);
        project.shared = mine.shared.clone();
        for s in &self.shared {
            if !project.shared.iter().any(|o| o.id == s.id) {
                project.shared.push(s.clone());
            }
        }
        forget_old(&mut project.shared);
        project.tidy();
        Ok(project)
    }
}

fn forget_old(shared: &mut Vec<Arc<Shared>>) {
    shared.drain(..shared.len().saturating_sub(REMEMBERED));
}

/// Taking only some of the changes can leave things that point at nothing.
fn repair(p: &mut Project) {
    let calendars: HashSet<CalendarId> = p.calendars.iter().map(|c| c.0).collect();
    let groups: HashSet<GroupId> = p.groups.iter().map(|g| g.id).collect();
    let people: HashSet<ResourceId> = p.resources.iter().map(|r| r.id).collect();
    let tags: HashSet<(TagId, u64)> =
        p.tags.iter().flat_map(|t| t.values.iter().map(|v| (t.id, v.id))).collect();
    let tasks: HashSet<TaskId> = p.tasks.iter().map(|t| t.id).collect();
    if !calendars.contains(&p.default_calendar)
        && let Some(first) = p.calendars.first()
    {
        p.default_calendar = first.0;
    }
    for g in &mut p.groups {
        g.parent = g.parent.filter(|id| groups.contains(id));
    }
    for t in &mut p.tasks {
        t.group = t.group.filter(|id| groups.contains(id));
        t.calendar = t.calendar.filter(|id| calendars.contains(id));
        t.resources.retain(|a| people.contains(&a.resource));
        t.tags.retain(|tag| tags.contains(tag));
    }
    p.links.retain(|l| tasks.contains(&l.from) && tasks.contains(&l.to));
    for l in &mut p.links {
        if matches!(l.lag_on, LagOn::Calendar(id) if !calendars.contains(&id)) {
            l.lag_on = LagOn::default();
        }
    }
}

impl App {
    /// Saves a copy for a colleague. Both copies remember the job as it is now.
    pub fn share_to(&mut self, path: &Path) -> Result<String, String> {
        self.finish_edit();
        let same = |own: &Path| own == path || own.canonicalize().ok().zip(path.canonicalize().ok()).is_some_and(|(a, b)| a == b);
        if self.path.as_deref().is_some_and(same) {
            return Err("That is your own file. Pick another name for the copy.".into());
        }
        let id = std::time::SystemTime::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos() as u64);
        let now = Project { shared: vec![], ..self.project.clone() };
        let now = Arc::new(Shared { id, project: now });
        let mut copy = self.project.clone();
        copy.shared.push(now.clone());
        forget_old(&mut copy.shared);
        files::save(path, &copy)?;
        self.remember_shared(&now);
        Ok(format!("Made {}. When it comes back, use File, Bring in changes", path.display()))
    }

    pub fn bring_in_changes(&mut self, path: &Path) {
        self.finish_edit();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let phone = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
        let review = if phone {
            std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| crate::phone::read(&self.project, &b))
        } else {
            files::load(path).map(|theirs| self.compare_with(&theirs, name.clone()))
        };
        match review {
            Ok(review) if review.changes.is_empty() && review.warning.is_none() => {
                self.notice = Some(format!("Nothing new in {name}"));
            }
            Ok(review) => self.review = Some(review),
            Err(e) => self.error = Some(format!("Could not bring in {name}: {e}")),
        }
    }

    fn compare_with(&self, theirs: &Project, name: String) -> Review {
        let mine = &self.project;
        let common = theirs.shared.iter().rev().find(|s| mine.shared.iter().any(|m| m.id == s.id));
        if let Some(common) = common {
            return compare(&common.project, mine, theirs, name);
        }
        let mut review = compare(mine, mine, theirs, name);
        review.warning = Some(
            "This copy was not made with \"Share a copy\", so there is no telling who changed what. \
             Everything that is different is listed, and nothing is ticked."
                .into(),
        );
        for c in &mut review.changes {
            c.take = false;
        }
        review
    }

    pub fn review_window(&mut self, ctx: &egui::Context) {
        let Some(review) = &mut self.review else { return };
        let (mut take, mut close) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("review")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(format!("Changes in {}", review.from));
            if let Some(warning) = &review.warning {
                ui.colored_label(ui.visuals().warn_fg_color, warning);
            }
            let clashes = review.changes.iter().filter(|c| c.clash).count();
            if clashes > 0 {
                let text = format!("Changed by both of you: {clashes}. Yours is kept unless you tick theirs.");
                ui.colored_label(ui.visuals().warn_fg_color, text);
            }
            ui.horizontal(|ui| {
                let ticked = review.changes.iter().filter(|c| c.take).count();
                ui.label(format!("{ticked} of {} ticked", review.changes.len()));
                for (text, on) in [("Tick all", true), ("Tick none", false)] {
                    if ui.small_button(text).clicked() {
                        review.changes.iter_mut().for_each(|c| c.take = on);
                    }
                }
            });
            ui.separator();
            // Only what is on show is drawn, as there can be thousands.
            let mut rows: Vec<(usize, bool)> = vec![];
            for (i, c) in review.changes.iter().enumerate() {
                if i == 0 || review.changes[i - 1].about != c.about {
                    rows.push((i, true));
                }
                rows.push((i, false));
            }
            let height = ui.spacing().interact_size.y;
            let area = egui::ScrollArea::vertical().max_height(340.0).auto_shrink([false, true]);
            area.show_rows(ui, height, rows.len(), |ui, range| {
                for (i, title) in &rows[range] {
                    let c = &mut review.changes[*i];
                    ui.horizontal(|ui| {
                        ui.set_height(height);
                        if *title {
                            ui.add(egui::Label::new(egui::RichText::new(&c.about).strong()).truncate());
                            return;
                        }
                        let text = c.text.clone();
                        ui.add_space(10.0);
                        let shown = egui::RichText::new(&text);
                        let shown = if c.clash { shown.color(ui.visuals().warn_fg_color) } else { shown };
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        ui.checkbox(&mut c.take, shown).on_hover_text(&text);
                    });
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                take = ui.button("Bring in ticked").clicked();
                close = ui.button("Cancel").clicked();
            });
        });
        if take {
            let review = self.review.take();
            let Some(review) = review else { return };
            let result = review.apply(&self.project).and_then(|p| self.edit(|mine| *mine = p));
            match result {
                Ok(()) => {
                    let count = review.changes.iter().filter(|c| c.take).count();
                    self.notice = Some(format!("Brought in {count} changes from {}. Ctrl+Z takes them back", review.from));
                }
                // Such as links that go round in a loop only when both sides are put together.
                Err(e) => {
                    self.error = Some(format!("These do not fit together. {}. Untick some and try again.", e.trim_end_matches('.')));
                    self.review = Some(review);
                }
            }
        } else if close || modal.should_close() {
            self.review = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use engine::{Link, LinkKind};

    use super::*;
    use crate::text::tests::Random;

    fn texts(r: &Review) -> Vec<String> {
        r.changes.iter().map(|c| format!("{}{}: {}", if c.clash { "!" } else { "" }, c.about, c.text)).collect()
    }

    #[test]
    fn both_sides_work_is_kept() {
        let base = files::big_example().unwrap();
        let (mut mine, mut theirs) = (base.clone(), base.clone());
        let last = base.tasks.iter().map(|t| t.id.0).max().unwrap();
        let place = |p: &Project, name: &str| p.tasks.iter().position(|t| t.name == name).unwrap();
        let (dig, plaster) = (place(&base, "Dig foundations"), place(&base, "Plaster"));
        mine.tasks[dig].duration = 480;
        mine.tasks[plaster].notes = "Mine".into();
        mine.tasks.push(Task::new(TaskId(last + 1), "My new task", 480));

        theirs.tasks[dig].duration = 960;
        theirs.tasks[dig].name = "Dig deep".into();
        theirs.tasks[plaster].cost = 5.0;
        let mut new = Task::new(TaskId(last + 1), "Their new task", 960);
        new.group = base.tasks[dig].group;
        theirs.tasks.push(new);
        theirs.links.push(Link::new(base.tasks[dig].id, TaskId(last + 1), LinkKind::FinishToStart));
        let gone = place(&theirs, "Fix snags");
        let mut lines = theirs.lines();
        lines.retain(|l| l.item != Item::Task(theirs.tasks[gone].id));
        theirs.set_lines(&lines);
        mine.tidy();

        let mut r = compare(&base, &mine, &theirs, "x".into());
        let seen = texts(&r);
        for line in [
            "!Dig foundations: How long: 2d (yours is 1d)",
            "Dig foundations: Name: Dig deep (was Dig foundations)",
            "Plaster: Extra cost: £5 (was £0)",
            "Their new task: New",
            "Fix snags: Deleted",
        ] {
            assert!(seen.iter().any(|s| s == line), "{line} is not in {seen:#?}");
        }
        assert!(!seen.iter().any(|s| s.contains("My new")), "{seen:#?}");
        let merged = r.apply(&mine).unwrap();
        let name = |n: &str| merged.tasks.iter().find(|t| t.name == n);
        assert_eq!(name("Dig deep").unwrap().duration, 480, "mine is kept when both changed it");
        assert_eq!((name("Plaster").unwrap().notes.as_str(), name("Plaster").unwrap().cost), ("Mine", 5.0));
        assert!(name("Fix snags").is_none());
        let (a, b) = (name("My new task").unwrap(), name("Their new task").unwrap());
        assert_eq!(a.id, TaskId(last + 1));
        assert!(a.id != b.id && b.group == base.tasks[dig].group);
        assert!(merged.links.iter().any(|l| l.to == b.id), "its link came with it");
        engine::schedule(&merged).unwrap();

        // Without the new task, its link does not come either.
        r.changes.iter_mut().for_each(|c| c.take = false);
        assert_eq!(r.apply(&mine).unwrap(), mine);
    }

    /// With all of it ticked and nothing changed here, the result must be exactly theirs.
    #[test]
    fn taking_everything_gives_their_copy() {
        let mut random = Random(7);
        for round in 0..150 {
            let mut base = files::big_example().unwrap();
            base.tidy();
            let mut theirs = base.clone();
            for _ in 0..random.below(12) + 1 {
                let at = random.below(theirs.tasks.len());
                match random.below(9) {
                    0 => theirs.tasks[at].duration += 60,
                    1 => theirs.tasks[at].notes = format!("Note {round}"),
                    2 => theirs.tasks[at].resources.clear(),
                    3 => theirs.tasks[at].calendar = None,
                    4 => {
                        let mut lines = theirs.lines();
                        lines.remove(random.below(lines.len()));
                        theirs.set_lines(&lines);
                    }
                    5 => {
                        let id = theirs.tasks.iter().map(|t| t.id.0).max().unwrap() + 1;
                        let mut lines = theirs.lines();
                        lines.insert(random.below(lines.len()), engine::Line { item: Item::Task(TaskId(id)), depth: 1 });
                        theirs.tasks.push(Task::new(TaskId(id), format!("New {id}"), 480));
                        theirs.set_lines(&lines);
                    }
                    6 => {
                        let mut lines = theirs.lines();
                        let (from, to) = (random.below(lines.len()), random.below(lines.len()));
                        let line = lines.remove(from);
                        lines.insert(to, line);
                        theirs.set_lines(&lines);
                    }
                    7 => theirs.links.truncate(theirs.links.len().saturating_sub(1)),
                    _ => theirs.name = format!("Job {round}"),
                }
                theirs.tidy();
            }
            let r = compare(&base, &base, &theirs, "x".into());
            assert!(r.changes.iter().all(|c| c.take && !c.clash));
            let mut merged = r.apply(&base).unwrap();
            merged.tidy();
            let sorted = |mut p: Project| {
                p.links.sort_by_key(|l| (l.from, l.to, l.kind as u8));
                p
            };
            assert_eq!(sorted(merged), sorted(theirs.clone()), "round {round}");
            assert!(compare(&base, &theirs, &theirs, "x".into()).changes.is_empty());
        }
    }
}
