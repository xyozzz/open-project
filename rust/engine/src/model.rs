use std::fmt;
use std::sync::Arc;

use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::{Calendar, Item};

/// Local wall-clock time on site, to the minute. Clock changes are ignored.
pub type Time = NaiveDateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TaskId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GroupId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CalendarId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TagId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ResourceId(pub u64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub start: Time,
    /// Date the job is required to finish. Float is measured to this if it is set,
    /// otherwise to the calculated finish.
    pub required_finish: Option<Time>,
    pub default_calendar: CalendarId,
    pub calendars: Vec<(CalendarId, Calendar)>,
    pub groups: Vec<Group>,
    pub tasks: Vec<Task>,
    pub links: Vec<Link>,
    /// The order of tasks and groups together. Use `lines` and `set_lines`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outline: Vec<Item>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<SavedView>,
    /// Progress is known up to here. Work not done yet cannot be planned before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_date: Option<Time>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baselines: Vec<Baseline>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<Resource>,
    /// Written in front of amounts of money.
    #[serde(default = "pounds", skip_serializing_if = "is_pounds")]
    pub currency: String,
    /// How short and long tasks could turn out, in percent, unless they say so themselves.
    #[serde(default = "usual_guess", skip_serializing_if = "is_usual_guess")]
    pub guess: (u16, u16),
    /// The file with the 3D model of the building.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The project as it was each time a copy was shared with someone, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<Arc<Shared>>,
}

/// An older version that a colleague has too, to tell who changed what since.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shared {
    pub id: u64,
    pub project: Project,
}

pub fn usual_guess() -> (u16, u16) {
    (90, 130)
}

fn is_usual_guess(guess: &(u16, u16)) -> bool {
    *guess == usual_guess()
}

fn pounds() -> String {
    "£".into()
}

fn is_pounds(currency: &String) -> bool {
    *currency == pounds()
}

fn is_zero(n: &f64) -> bool {
    *n == 0.0
}

/// A trade, a person, a machine or a material.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resource {
    pub id: ResourceId,
    pub name: String,
    pub kind: ResourceKind,
    /// How many there are. Not used for materials.
    pub available: f64,
    /// What one costs: for each day's work, or for each unit of a material.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rate: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceKind {
    Person,
    Machine,
    Material,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Assignment {
    pub resource: ResourceId,
    /// How many work on the task, or how much material it uses in total.
    pub amount: f64,
}

/// The dates as they were at one time, to compare with later.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Baseline {
    pub name: String,
    pub tasks: Vec<(TaskId, Time, Time)>,
    /// The planned costs at the time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub costs: Vec<(TaskId, f64)>,
}

/// A label with values to choose from, such as Trade: Bricklayer, Joiner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    pub id: TagId,
    pub name: String,
    pub values: Vec<TagValue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TagValue {
    pub id: u64,
    pub name: String,
    pub colour: [u8; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedView {
    pub name: String,
    pub settings: ViewSettings,
}

/// What is on show. Never changes any dates.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    pub find: String,
    pub critical: bool,
    pub tags: Vec<(TagId, u64)>,
    /// Tasks at work at any time between these dates.
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    /// Columns that are not shown.
    pub hidden: Vec<String>,
    pub colour_by: Option<TagId>,
    /// Name of the baseline shown under the bars.
    pub baseline: Option<String>,
}

impl Project {
    /// `None` means the default calendar.
    pub fn calendar(&self, id: Option<CalendarId>) -> Option<&Calendar> {
        let id = id.unwrap_or(self.default_calendar);
        self.calendars.iter().find(|(i, _)| *i == id).map(|(_, c)| c)
    }
}

/// A folder of tasks. Its dates come from what is inside it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub parent: Option<GroupId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub name: String,
    pub group: Option<GroupId>,
    /// Working minutes. Zero makes it a milestone.
    pub duration: u32,
    /// `None` uses the project's default calendar.
    pub calendar: Option<CalendarId>,
    pub constraint: Constraint,
    /// Only gives a warning when missed; never moves the task.
    pub deadline: Option<Time>,
    /// Pauses that cut the task into pieces, in order. See `Task::splits_in_use`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub splits: Vec<Split>,
    /// At most one value for each tag.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<(TagId, u64)>,
    #[serde(default, skip_serializing_if = "Progress::is_none")]
    pub progress: Progress,
    /// Each resource at most once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<Assignment>,
    /// Money on top of what the resources cost, such as a fixed price.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cost: f64,
    /// What it has really cost so far, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<f64>,
    /// The shortest and longest it could take, in working minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<(u32, u32)>,
    /// The parts of the 3D model that this task builds, by their own numbers in the model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

/// What has really happened. Once a task has started, links no longer move it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// 0 to 100.
    pub percent: u8,
    pub started: Option<Time>,
    pub finished: Option<Time>,
}

impl Progress {
    pub fn is_none(&self) -> bool {
        *self == Progress::default()
    }
}

/// A pause in a task, in working minutes on its calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Split {
    /// Work done before the pause, from the start of the task.
    pub after: u32,
    pub gap: u32,
}

impl Task {
    pub fn new(id: TaskId, name: impl Into<String>, duration: u32) -> Self {
        Task {
            id,
            name: name.into(),
            group: None,
            duration,
            calendar: None,
            constraint: Constraint::Asap,
            deadline: None,
            splits: vec![],
            tags: vec![],
            progress: Progress::default(),
            resources: vec![],
            cost: 0.0,
            spent: None,
            range: None,
            parts: vec![],
            notes: String::new(),
        }
    }

    /// Leaves out pauses that make no sense, such as those past the end of a task that
    /// has been made shorter.
    pub fn splits_in_use(&self) -> impl Iterator<Item = Split> {
        let mut last = 0;
        self.splits.iter().copied().filter(move |s| {
            let ok = s.after > last && s.after < self.duration && s.gap > 0;
            if ok {
                last = s.after;
            }
            ok
        })
    }

    /// Each piece as working minutes from the start of the task: when it begins and ends.
    pub fn pieces(&self) -> Vec<(i64, i64)> {
        let (mut pieces, mut work, mut paused) = (vec![], 0, 0);
        for s in self.splits_in_use() {
            pieces.push((work + paused, s.after as i64 + paused));
            work = s.after as i64;
            paused += s.gap as i64;
        }
        pieces.push((work + paused, self.duration as i64 + paused));
        pieces
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Constraint {
    #[default]
    Asap,
    /// As late as possible without delaying any other task.
    Alap,
    StartNoEarlier(Time),
    FinishNoEarlier(Time),
    StartNoLater(Time),
    FinishNoLater(Time),
    /// Locked: links cannot move the task, a clash is reported instead.
    MustStart(Time),
    MustFinish(Time),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LinkKind {
    FinishToStart,
    StartToStart,
    FinishToFinish,
    StartToFinish,
}

/// Which clock a link's lag is counted on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LagOn {
    Predecessor,
    #[default]
    Successor,
    Calendar(CalendarId),
    /// Every hour counts, including nights and weekends.
    Elapsed,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub from: TaskId,
    pub to: TaskId,
    pub kind: LinkKind,
    /// Minutes to wait; negative overlaps the tasks.
    pub lag: i32,
    pub lag_on: LagOn,
}

impl Link {
    pub fn new(from: TaskId, to: TaskId, kind: LinkKind) -> Self {
        Link { from, to, kind, lag: 0, lag_on: LagOn::default() }
    }
}

/// The project cannot be calculated until this is fixed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    DuplicateTask(TaskId),
    DuplicateGroup(GroupId),
    DuplicateCalendar(CalendarId),
    UnknownTask(TaskId),
    UnknownGroup(GroupId),
    UnknownCalendar(CalendarId),
    /// Shifts are out of order, overlapping, or past midnight.
    BadShifts(CalendarId),
    NoWorkingTime(CalendarId),
    SelfLink(TaskId),
    DuplicateLink(TaskId, TaskId),
    /// The tasks in the loop, in link order; the last links back to the first.
    Loop(Vec<TaskId>),
    GroupLoop(GroupId),
    /// A date fell outside the 20 years before to 80 years after the project start.
    DateOutOfRange,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::DuplicateTask(t) => write!(f, "Two tasks share the ID {}", t.0),
            Error::DuplicateGroup(g) => write!(f, "Two groups share the ID {}", g.0),
            Error::DuplicateCalendar(c) => write!(f, "Two calendars share the ID {}", c.0),
            Error::UnknownTask(t) => write!(f, "A link points to task {}, which does not exist", t.0),
            Error::UnknownGroup(g) => write!(f, "Group {} does not exist", g.0),
            Error::UnknownCalendar(c) => write!(f, "Calendar {} does not exist", c.0),
            Error::BadShifts(c) => write!(f, "Calendar {} has shifts that overlap or run past midnight", c.0),
            Error::NoWorkingTime(c) => write!(f, "Calendar {} has no working time", c.0),
            Error::SelfLink(t) => write!(f, "Task {} is linked to itself", t.0),
            Error::DuplicateLink(a, b) => write!(f, "Tasks {} and {} already have that link", a.0, b.0),
            Error::Loop(path) => {
                write!(f, "The links go round in a loop: ")?;
                for t in path {
                    write!(f, "{} → ", t.0)?;
                }
                write!(f, "{}", path[0].0)
            }
            Error::GroupLoop(g) => write!(f, "Group {} is inside itself", g.0),
            Error::DateOutOfRange => write!(f, "A date is too far from the project start"),
        }
    }
}

impl std::error::Error for Error {}

/// The dates were calculated, but something the user asked for is not met.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Warning {
    /// The links or project start clash with the task's constraint.
    ConstraintBroken(TaskId),
    /// The task is locked to a time when nobody works, so it uses the nearest working time.
    LockedOutsideWork(TaskId),
    DeadlineMissed(TaskId),
    RequiredFinishMissed,
}
