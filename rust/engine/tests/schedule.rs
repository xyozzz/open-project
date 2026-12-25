//! Names start with the design document's feature or fixture IDs.

use std::time::{Duration, Instant};

use chrono::NaiveDate;
use engine::*;

const D: u32 = 480;
const CAL: CalendarId = CalendarId(1);
const CURING: CalendarId = CalendarId(2);

/// January 2026; the 5th is a Monday.
fn at(day: u32, hour: u32) -> Time {
    date(day).and_hms_opt(hour, 0, 0).unwrap()
}
fn date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
}
fn fs(a: u64, b: u64) -> Link {
    link(a, b, LinkKind::FinishToStart, 0)
}
fn link(a: u64, b: u64, kind: LinkKind, lag: i32) -> Link {
    Link { lag, ..Link::new(TaskId(a), TaskId(b), kind) }
}
/// Tasks are numbered from 1.
fn project(durations: &[u32], links: &[Link]) -> Project {
    Project {
        name: String::new(),
        start: at(5, 8),
        required_finish: None,
        default_calendar: CAL,
        calendars: vec![(CAL, Calendar::standard()), (CURING, Calendar::continuous())],
        groups: vec![],
        tasks: (1..).zip(durations).map(|(i, d)| Task::new(TaskId(i), format!("T{i}"), *d)).collect(),
        links: links.to_vec(),
        outline: vec![],
        tags: vec![],
        views: vec![],
        progress_date: None,
        baselines: vec![],
        resources: vec![],
        currency: "£".into(),
        guess: engine::usual_guess(),
        model: None,
        shared: vec![],
    }
}
fn small_house() -> Project {
    // Site setup, Foundations, Frame, Roof, Garden, Handover
    project(
        &[2 * D, 5 * D, 4 * D, 3 * D, 3 * D, 0],
        &[fs(1, 2), fs(2, 3), fs(3, 4), fs(1, 5), fs(4, 6), fs(5, 6)],
    )
}
fn get(s: &Schedule, id: u64) -> &TaskDates {
    &s.tasks[&TaskId(id)]
}
fn days(minutes: i64) -> f64 {
    minutes as f64 / D as f64
}

#[test]
fn t01_small_house_takes_14_days() {
    let s = schedule(&small_house()).unwrap();
    assert_eq!(s.finish, at(22, 17)); // the 14th working day from Monday the 5th
    assert_eq!((get(&s, 6).start, get(&s, 6).finish), (at(22, 17), at(22, 17)));
    for id in [1, 2, 3, 4, 6] {
        assert!(get(&s, id).critical);
    }
    assert_eq!((days(get(&s, 5).total_float), days(get(&s, 5).free_float)), (9.0, 9.0));
    assert!(!get(&s, 5).critical);
    let driving: Vec<bool> = s.links.iter().map(|l| l.driving).collect();
    assert_eq!(driving, [true, true, true, true, true, false]);
    assert_eq!(s.links[5].slack, 9 * D as i64);
    assert_eq!(s.warnings, []);
}

#[test]
fn t02_four_link_kinds() {
    use LinkKind::*;
    let cases = [
        (FinishToStart, at(12, 8), at(14, 17)),
        (StartToStart, at(5, 8), at(7, 17)),
        (FinishToFinish, at(7, 8), at(9, 17)),
        (StartToFinish, at(5, 8), at(7, 17)),
    ];
    for (kind, start, finish) in cases {
        let s = schedule(&project(&[5 * D, 3 * D], &[link(1, 2, kind, 0)])).unwrap();
        assert_eq!((get(&s, 2).start, get(&s, 2).finish), (start, finish), "{kind:?}");
    }
}

#[test]
fn t03_holiday_pushes_finish_to_next_monday() {
    let mut p = project(&[5 * D], &[]);
    p.calendars[0].1.exceptions.push(Exception { from: date(7), to: date(7), shifts: vec![] });
    assert_eq!(schedule(&p).unwrap().finish, at(12, 17));
}

#[test]
fn cal02_later_exception_wins_and_can_add_overtime() {
    let mut p = project(&[6 * D], &[]);
    let day = p.calendars[0].1.week[0].clone();
    p.calendars[0].1.exceptions = vec![
        Exception { from: date(10), to: date(11), shifts: vec![] },
        Exception { from: date(10), to: date(10), shifts: day },
    ];
    assert_eq!(schedule(&p).unwrap().finish, at(10, 17)); // Saturday
}

#[test]
fn t04_loop_is_refused_with_its_path() {
    let p = project(&[D, D, D, D], &[fs(4, 1), fs(1, 2), fs(2, 3), fs(3, 1)]);
    let Err(Error::Loop(mut path)) = schedule(&p) else { panic!("expected a loop") };
    let first = path.iter().position(|t| *t == TaskId(1)).unwrap();
    path.rotate_left(first);
    assert_eq!(path, [TaskId(1), TaskId(2), TaskId(3)]);
}

#[test]
fn t05_missed_target_gives_negative_float() {
    let mut p = small_house();
    p.required_finish = Some(at(21, 17)); // 13 working days
    let s = schedule(&p).unwrap();
    assert_eq!(s.finish, at(22, 17)); // never faked
    assert_eq!(days(get(&s, 1).total_float), -1.0);
    assert_eq!(days(get(&s, 5).total_float), 8.0);
    assert_eq!(s.warnings, [Warning::RequiredFinishMissed]);
}

#[test]
fn lnk02_lag_and_lead() {
    let start = |l: Link| get(&schedule(&project(&[5 * D, D], &[l])).unwrap(), 2).start;
    let kind = LinkKind::FinishToStart;
    assert_eq!(start(link(1, 2, kind, 2 * D as i32)), at(14, 8));
    assert_eq!(start(link(1, 2, kind, -2 * D as i32)), at(8, 8));
    // Friday 17:00 plus 24 real hours is Saturday, so work waits for Monday.
    assert_eq!(start(Link { lag_on: LagOn::Elapsed, ..link(1, 2, kind, 1440) }), at(12, 8));
    // Three days of curing uses up the weekend and ends Monday 17:00.
    let curing = Link { lag_on: LagOn::Calendar(CURING), ..link(1, 2, kind, 3 * 1440) };
    assert_eq!(start(curing), at(13, 8));
}

#[test]
fn lnk03_bad_links() {
    let err = |links: &[Link]| schedule(&project(&[D, D], links)).unwrap_err();
    assert_eq!(err(&[fs(1, 1)]), Error::SelfLink(TaskId(1)));
    assert_eq!(err(&[fs(1, 9)]), Error::UnknownTask(TaskId(9)));
    assert_eq!(err(&[fs(1, 2), fs(1, 2)]), Error::DuplicateLink(TaskId(1), TaskId(2)));
}

#[test]
fn lnk04_tied_drivers_are_both_named() {
    let p = project(&[2 * D, 2 * D, D, D], &[fs(1, 4), fs(2, 4), fs(3, 4)]);
    let s = schedule(&p).unwrap();
    assert_eq!(get(&s, 4).drivers, [Driver::Link(0), Driver::Link(1)]);
    assert_eq!(get(&s, 1).drivers, [Driver::ProjectStart]);
}

#[test]
fn cal03_task_calendar_works_through_the_weekend() {
    let mut p = project(&[5 * D, 1440, D], &[fs(1, 2), fs(2, 3)]);
    p.tasks[1].calendar = Some(CURING);
    let s = schedule(&p).unwrap();
    assert_eq!((get(&s, 2).start, get(&s, 2).finish), (at(9, 17), at(10, 17)));
    assert_eq!(get(&s, 3).start, at(12, 8));
    // Curing may run on until Monday 08:00 without delaying anyone.
    assert_eq!(get(&s, 2).total_float, 39 * 60);
}

#[test]
fn cal06_constraints() {
    let with = |c: Constraint| {
        let mut p = project(&[5 * D, 2 * D], &[fs(1, 2)]);
        p.tasks[1].constraint = c;
        schedule(&p).unwrap()
    };
    let broken = [Warning::ConstraintBroken(TaskId(2))];

    let s = with(Constraint::StartNoEarlier(at(14, 8)));
    assert_eq!(get(&s, 2).start, at(14, 8));
    assert_eq!(get(&s, 2).drivers, [Driver::Constraint]);
    assert_eq!(get(&with(Constraint::FinishNoEarlier(at(16, 17))), 2).start, at(15, 8));

    let s = with(Constraint::FinishNoLater(at(12, 17)));
    assert_eq!(get(&s, 2).finish, at(13, 17));
    assert_eq!(days(get(&s, 1).total_float), -1.0);
    assert_eq!(s.warnings, broken);
    assert_eq!(with(Constraint::StartNoLater(at(12, 8))).warnings, []);

    // Locked dates stay put and report the clash.
    let s = with(Constraint::MustStart(at(8, 8)));
    assert_eq!(get(&s, 2).start, at(8, 8));
    assert_eq!(days(get(&s, 1).total_float), -2.0);
    assert_eq!(s.warnings, broken);
    assert_eq!(get(&with(Constraint::MustFinish(at(20, 17))), 2).start, at(19, 8));
    let s = with(Constraint::MustStart(at(17, 8)));
    assert_eq!(s.warnings, [Warning::LockedOutsideWork(TaskId(2))]);
}

#[test]
fn cal06_as_late_as_possible_and_deadline() {
    let mut p = small_house();
    p.tasks[4].constraint = Constraint::Alap;
    p.tasks[4].deadline = Some(at(21, 17));
    let s = schedule(&p).unwrap();
    assert_eq!((get(&s, 5).start, get(&s, 5).early_start), (at(20, 8), at(7, 8)));
    assert_eq!(s.finish, at(22, 17));
    assert_eq!(s.warnings, [Warning::DeadlineMissed(TaskId(5))]);
}

#[test]
fn wbs02_groups_cover_their_tasks() {
    let mut p = small_house();
    let group = |id, parent: Option<u64>| Group {
        id: GroupId(id),
        name: String::new(),
        parent: parent.map(GroupId),
    };
    p.groups = vec![group(1, None), group(2, Some(1)), group(3, None)];
    p.tasks[1].group = Some(GroupId(2));
    p.tasks[4].group = Some(GroupId(1));
    let s = schedule(&p).unwrap();
    let outer = s.groups[&GroupId(1)];
    assert_eq!((outer.start, outer.finish, outer.critical), (at(7, 8), at(13, 17), true));
    assert!(!s.groups.contains_key(&GroupId(3)));

    p.groups[0].parent = Some(GroupId(2));
    assert!(matches!(schedule(&p), Err(Error::GroupLoop(_))));
}

#[test]
fn silly_input_is_refused_not_a_crash() {
    let mut p = project(&[u32::MAX], &[]);
    assert_eq!(schedule(&p), Err(Error::DateOutOfRange));
    p.tasks[0].duration = D;
    p.tasks[0].constraint = Constraint::StartNoEarlier(Time::MAX);
    assert_eq!(schedule(&p), Err(Error::DateOutOfRange));
    p.start = Time::MAX;
    assert_eq!(schedule(&p), Err(Error::DateOutOfRange));
    let mut p = project(&[D], &[]);
    p.calendars[0].1.week = Default::default();
    assert_eq!(schedule(&p), Err(Error::NoWorkingTime(CAL)));
    p.calendars[0].1.week[0] = vec![Shift { start: 600, end: 500 }];
    assert_eq!(schedule(&p), Err(Error::BadShifts(CAL)));
    assert_eq!(schedule(&project(&[], &[])).unwrap().finish, at(5, 8));
}

/// The example files shared with the first prototype. They count in whole days.
#[test]
fn example_files() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../cases");
    let mut count = 0;
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let case: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let input = &case["project"];
        let day = |v: &serde_json::Value| v.as_str().unwrap().parse::<NaiveDate>().unwrap();
        let mut p = project(&[], &[]);
        p.start = day(&input["start"]).and_hms_opt(8, 0, 0).unwrap();
        for h in input["holidays"].as_array().unwrap() {
            let shifts = vec![];
            p.calendars[0].1.exceptions.push(Exception { from: day(h), to: day(h), shifts });
        }
        for t in input["tasks"].as_array().unwrap() {
            let minutes = t["duration"].as_u64().unwrap() as u32 * D;
            let mut task = Task::new(TaskId(t["id"].as_u64().unwrap()), "", minutes);
            if t["not_before"].is_string() {
                let time = day(&t["not_before"]).and_hms_opt(8, 0, 0).unwrap();
                task.constraint = Constraint::StartNoEarlier(time);
            }
            p.tasks.push(task);
        }
        for l in input["links"].as_array().unwrap() {
            let kind = match l["type"].as_str().unwrap() {
                "FS" => LinkKind::FinishToStart,
                "SS" => LinkKind::StartToStart,
                "FF" => LinkKind::FinishToFinish,
                _ => LinkKind::StartToFinish,
            };
            let lag = l["lag"].as_i64().unwrap() as i32 * D as i32;
            p.links.push(link(l["from"].as_u64().unwrap(), l["to"].as_u64().unwrap(), kind, lag));
        }
        let s = schedule(&p).unwrap();
        // Offsets become dates by scheduling a task of that length from the project start.
        let finish_of = |offset: i64| {
            let mut q = p.clone();
            (q.tasks, q.links) = (vec![Task::new(TaskId(1), "", offset as u32 * D)], vec![]);
            schedule(&q).unwrap().finish
        };
        for (id, want) in case["expect"].as_object().unwrap() {
            let got = get(&s, id.parse().unwrap());
            for (key, value) in want.as_object().unwrap() {
                let ok = match key.as_str() {
                    "es" => {
                        let offset = value.as_i64().unwrap();
                        got.early_start == p.start && offset == 0
                            || offset > 0 && got.early_start >= finish_of(offset)
                    }
                    "ef" => got.early_finish == finish_of(value.as_i64().unwrap()),
                    "total_float" => got.total_float == value.as_i64().unwrap() * D as i64,
                    "free_float" => got.free_float == value.as_i64().unwrap() * D as i64,
                    "start" => got.start.date() == day(value),
                    "finish" => got.finish.date() == day(value),
                    other => panic!("unknown key {other}"),
                };
                assert!(ok, "{path:?} task {id} {key}: wanted {value}, got {got:?}");
            }
        }
        count += 1;
    }
    assert_eq!(count, 7);
}

/// Small repeatable random numbers.
struct Random(u64);
impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

fn random_project(r: &mut Random, tasks: u64, links: u64) -> Project {
    use LinkKind::*;
    let mut p = project(&[], &[]);
    let mut six_day = Calendar::standard();
    six_day.week[5] = vec![Shift { start: 540, end: 780 }];
    p.calendars.push((CalendarId(3), six_day));
    for id in 1..=tasks {
        let minutes = if r.below(6) == 0 { 0 } else { r.below(3000) as u32 + 1 };
        let mut t = Task::new(TaskId(id), "", minutes);
        t.calendar = Some(CalendarId(r.below(3) + 1));
        if r.below(3) == 0 {
            t.splits = [200, 700]
                .map(|after| Split { after: after + r.below(400) as u32, gap: r.below(900) as u32 })
                .into();
        }
        p.tasks.push(t);
    }
    let mut used = std::collections::HashSet::new();
    for _ in 0..links {
        let a = r.below(tasks - 1) + 1;
        let b = a + 1 + r.below((tasks - a).min(50));
        let kind = [FinishToStart, StartToStart, FinishToFinish, StartToFinish][r.below(4) as usize];
        if used.insert((a, b, kind)) {
            let lag_on = [LagOn::Predecessor, LagOn::Successor, LagOn::Elapsed, LagOn::Calendar(CAL)];
            let lag = if r.below(2) == 0 { 0 } else { r.below(2400) as i32 - 900 };
            p.links.push(Link { lag_on: lag_on[r.below(4) as usize], ..link(a, b, kind, lag) });
        }
    }
    p
}

/// Checks float by brute force: a task moved to its latest dates must not delay the job,
/// and one minute later must.
#[test]
fn cpm02_float_is_exact_on_random_jobs() {
    std::thread::scope(|scope| {
        for part in 0..4 {
            scope.spawn(move || check_float(part * 100..(part + 1) * 100));
        }
    });
}

fn check_float(seeds: std::ops::Range<u64>) {
    let minute = chrono::Duration::minutes(1);
    for seed in seeds {
        let p = random_project(&mut Random(seed), 8, 12);
        let s = schedule(&p).unwrap();
        for (i, t) in p.tasks.iter().enumerate() {
            let dates = &s.tasks[&t.id];
            assert!(dates.total_float >= 0 && dates.free_float >= 0, "seed {seed} {:?}", t.id);
            assert!(dates.free_float <= dates.total_float, "seed {seed} {:?}", t.id);
            let finish_if_held_to = |time| {
                let mut q = p.clone();
                q.tasks[i].constraint = Constraint::StartNoEarlier(time);
                schedule(&q).unwrap().finish
            };
            let late = dates.late_start;
            assert_eq!(finish_if_held_to(late), s.finish, "seed {seed} {:?}", t.id);
            assert!(finish_if_held_to(late + minute) > s.finish, "seed {seed} {:?}", t.id);
        }
        assert!(s.tasks.values().any(|t| t.critical), "seed {seed}");
        assert_eq!(schedule(&p).unwrap(), s, "same input, same answer");
    }
}

#[test]
fn tsk03_split_tasks_keep_their_work_and_pause_between() {
    let mut p = project(&[5 * D, D], &[fs(1, 2)]);
    p.tasks[0].splits = vec![Split { after: 2 * D, gap: D }];
    let s = schedule(&p).unwrap();
    let t = get(&s, 1);
    assert_eq!(t.pieces, [(at(5, 8), at(6, 17)), (at(8, 8), at(12, 17))]);
    assert_eq!((t.start, t.finish), (at(5, 8), at(12, 17)));
    assert_eq!(get(&s, 2).start, at(13, 8));
    let c = Calendar::standard();
    let work: i64 = t.pieces.iter().map(|(a, b)| c.work_between(*a, *b)).sum();
    assert_eq!(work, 5 * D as i64);
    assert_eq!(c.work_between(at(9, 12), at(12, 9)), 5 * 60);
    assert_eq!(c.work_between(at(12, 9), at(9, 12)), 0);

    // Pauses that no longer fit are ignored, not an error.
    p.tasks[0].splits =
        [(2 * D, 0), (2 * D, D), (D, D), (5 * D, D), (9 * D, D)].map(|(after, gap)| Split { after, gap }).into();
    assert_eq!(schedule(&p).unwrap().tasks, s.tasks);
    p.tasks[0].duration = D;
    assert_eq!(get(&schedule(&p).unwrap(), 1).finish, at(5, 17));
    assert!(get(&schedule(&p).unwrap(), 1).pieces.is_empty());
}

#[test]
fn progress_moves_what_is_left() {
    let mut p = project(&[4 * D, 2 * D, D], &[fs(1, 2), fs(2, 3)]);
    // Half done, but five working days have gone by: two days are left.
    p.tasks[0].progress = Progress { percent: 50, started: Some(at(5, 8)), finished: None };
    let s = schedule(&p).unwrap();
    assert_eq!(get(&s, 1).finish, at(8, 17), "no progress date, so still on plan");
    p.progress_date = Some(at(12, 8));
    let s = schedule(&p).unwrap();
    assert_eq!((get(&s, 1).start, get(&s, 1).finish), (at(5, 8), at(13, 17)));
    assert_eq!(get(&s, 2).start, at(14, 8));
    assert_eq!(get(&s, 1).drivers, [Driver::Actual]);
    assert!(get(&s, 1).critical);

    // Finished tasks stay where they happened, even on a Sunday.
    p.tasks[0].progress =
        Progress { percent: 100, started: Some(at(5, 8)), finished: Some(at(11, 15)) };
    let s = schedule(&p).unwrap();
    let t = get(&s, 1);
    assert_eq!((t.finish, t.critical, t.total_float), (at(11, 15), false, 0));
    assert_eq!(get(&s, 2).start, at(12, 8));

    // Work that has not started cannot be planned in the past.
    p.progress_date = Some(at(14, 8));
    let s = schedule(&p).unwrap();
    assert_eq!((get(&s, 2).start, &get(&s, 2).drivers[..]), (at(14, 8), &[Driver::ProgressDate][..]));

    // Started before the task it waits for had finished: it stays, and holds nothing up.
    p.tasks[1].progress = Progress { percent: 100, started: Some(at(5, 8)), finished: Some(at(6, 17)) };
    p.tasks[0].progress = Progress::default();
    let s = schedule(&p).unwrap();
    assert_eq!(get(&s, 2).start, at(5, 8));
    assert!(get(&s, 1).total_float >= 0);
    assert_eq!(get(&s, 3).start, at(14, 8));

    // A locked or split task that has started follows what happened.
    let mut p = project(&[4 * D], &[]);
    p.tasks[0].constraint = Constraint::MustStart(at(20, 8));
    p.tasks[0].splits = vec![Split { after: D, gap: D }];
    p.tasks[0].progress = Progress { percent: 25, started: Some(at(6, 8)), finished: None };
    p.progress_date = Some(at(8, 8));
    let s = schedule(&p).unwrap();
    assert_eq!((get(&s, 1).start, get(&s, 1).finish), (at(6, 8), at(12, 17)));
    assert!(s.warnings.is_empty() && get(&s, 1).pieces.is_empty());
}

fn people(available: f64) -> Resource {
    let (id, name) = (ResourceId(1), "Joiner".into());
    Resource { id, name, kind: ResourceKind::Person, available, rate: 0.0 }
}
fn uses(p: &mut Project, task: usize, resource: u64, amount: f64) {
    p.tasks[task].resources.push(Assignment { resource: ResourceId(resource), amount });
}

#[test]
fn resource_needs_by_day() {
    use engine::resources::{overloads, usage};
    let mut p = project(&[2 * D, D / 2, D / 2, 0], &[fs(2, 3)]);
    p.resources = vec![
        people(2.0),
        Resource { id: ResourceId(2), kind: ResourceKind::Material, available: 0.0, ..people(0.0) },
    ];
    uses(&mut p, 0, 1, 2.0);
    uses(&mut p, 0, 2, 30.0);
    uses(&mut p, 1, 1, 1.0); // morning
    uses(&mut p, 2, 1, 1.0); // afternoon, so together one full day
    uses(&mut p, 3, 2, 5.0);
    let u = usage(&p, &schedule(&p).unwrap());
    let days = |id: u64| u[&ResourceId(id)].iter().map(|(d, n)| (*d, *n)).collect::<Vec<_>>();
    assert_eq!(days(1), [(date(5), 3.0), (date(6), 2.0)]);
    assert_eq!(days(2), [(date(5), 20.0), (date(6), 15.0)]);
    assert_eq!(overloads(&p, &u), [(ResourceId(1), date(5))]);
}

#[test]
fn levelling_removes_overloads_and_keeps_links() {
    use engine::resources::{level, overloads, usage};
    // Three jobs for one joiner at once. The one with a follower should go first.
    let mut p = project(&[2 * D, 3 * D, D, 5 * D], &[fs(1, 4)]);
    p.resources = vec![people(1.0)];
    for task in 0..3 {
        uses(&mut p, task, 1, 1.0);
    }
    let l = level(&p).unwrap();
    let s = schedule(&l.project).unwrap();
    assert_eq!((l.left, l.moved.len()), (0, 2));
    assert_eq!((get(&s, 1).start, s.finish), (at(5, 8), at(13, 17)));

    // Two needed but only one exists: nothing can fix that, and it does not go on forever.
    uses(&mut p, 3, 1, 2.0);
    assert!(level(&p).unwrap().left > 0);

    for seed in 0..40 {
        let r = &mut Random(seed + 500);
        let mut p = random_project(r, 12, 8);
        p.resources = vec![people(2.0)];
        for t in 0..12 {
            uses(&mut p, t, 1, 1.0 + r.below(2) as f64);
        }
        for t in &mut p.tasks {
            t.calendar = None;
            t.splits.clear();
        }
        let before = schedule(&p).unwrap();
        let l = level(&p).unwrap();
        let after = schedule(&l.project).unwrap();
        assert!(overloads(&l.project, &usage(&l.project, &after)).is_empty(), "seed {seed}");
        for t in &l.project.tasks {
            assert!(after.tasks[&t.id].start >= before.tasks[&t.id].start, "only ever later");
        }
        assert!(after.warnings.is_empty());
    }
}

#[test]
fn costs_and_earned_value_worked_out_by_hand() {
    use engine::costs::{baseline_by_day, by_day, earned, task_costs};
    let mut p = project(&[2 * D, 3 * D, 0], &[fs(1, 2), fs(2, 3)]);
    let material = ResourceKind::Material;
    p.resources = vec![
        Resource { rate: 200.0, ..people(2.0) },
        Resource { id: ResourceId(2), kind: material, rate: 10.0, ..people(0.0) },
    ];
    uses(&mut p, 0, 1, 2.0);
    uses(&mut p, 1, 2, 30.0);
    p.tasks[1].cost = 60.0;
    p.tasks[2].cost = 40.0;
    assert_eq!(task_costs(&p), [800.0, 360.0, 40.0]);
    let s = schedule(&p).unwrap();
    let money = by_day(&p, &s);
    let days: Vec<_> = money.iter().map(|(d, n)| (*d, *n)).collect();
    assert_eq!(
        days,
        [(date(5), 400.0), (date(6), 400.0), (date(7), 120.0), (date(8), 120.0), (date(9), 160.0)]
    );

    let baseline = Baseline {
        name: String::new(),
        tasks: p.tasks.iter().map(|t| (t.id, s.tasks[&t.id].start, s.tasks[&t.id].finish)).collect(),
        costs: p.tasks.iter().map(|t| t.id).zip(task_costs(&p)).collect(),
    };
    assert_eq!(baseline_by_day(&p, &baseline), money);
    p.tasks[0].progress.percent = 100;
    p.tasks[0].spent = Some(1000.0);
    p.tasks[1].progress.percent = 50; // so 180 spent, as nobody has said
    let e = earned(&p, &baseline, at(8, 8));
    assert_eq!((e.budget, e.planned, e.earned, e.spent), (1200.0, 920.0, 980.0, 1180.0));
    assert_eq!(e.forecast().unwrap().round(), 1445.0); // 1200 x 1180 / 980
    assert_eq!(earned(&p, &baseline, at(1, 8)).speed(), None);
    assert_eq!(earned(&p, &baseline, at(30, 8)).planned, 1200.0);
}

#[test]
fn every_penny_of_a_random_job_lands_on_a_day() {
    use engine::costs::{by_day, task_costs};
    for seed in 0..60 {
        let r = &mut Random(seed + 900);
        let mut p = random_project(r, 15, 12);
        p.resources = vec![Resource { rate: 187.5, ..people(2.0) }];
        for t in 0..15 {
            uses(&mut p, t, 1, r.below(4) as f64);
            p.tasks[t].cost = r.below(1000) as f64;
        }
        let Ok(s) = schedule(&p) else { continue };
        let (all, days) = (task_costs(&p).iter().sum::<f64>(), by_day(&p, &s).values().sum::<f64>());
        assert!((all - days).abs() < 1e-6, "seed {seed}: {all} {days}");
    }
}

#[test]
fn risk_gives_sensible_chances() {
    use engine::risk::simulate;
    use std::sync::atomic::AtomicBool;
    let try_out = |p: &Project| {
        simulate(p, 400, Duration::from_secs(30), &AtomicBool::new(false)).unwrap().unwrap()
    };
    // Nothing can go wrong, so every try is the plan.
    let mut p = small_house();
    p.guess = (100, 100);
    let r = try_out(&p);
    assert_eq!((r.chance_by(r.planned), r.date_with_chance(0.95)), (1.0, r.planned));

    // One task of 10 days that takes 8 to 16.
    let mut one = project(&[10 * D], &[]);
    one.tasks[0].range = Some((8 * D, 16 * D));
    let r = try_out(&one);
    assert!((r.chance_by(r.planned) - 0.25).abs() < 0.06, "the part of the triangle before 10");
    assert!(r.finishes.is_sorted() && r.date_with_chance(0.8) > r.date_with_chance(0.5));

    // Waiting for five such tasks at once is riskier than waiting for one.
    let mut five = project(&[10 * D; 5], &[]);
    five.tasks.iter_mut().for_each(|t| t.range = Some((8 * D, 16 * D)));
    let r5 = try_out(&five);
    assert!(r5.chance_by(r5.planned) < 0.02);
    assert_eq!(r5.critical.iter().sum::<u32>() / 400, 1, "one of them is the last each time");
    assert_eq!(r5.finishes, try_out(&five).finishes, "same job, same answer");

    // What is already finished cannot take longer.
    one.tasks[0].progress = Progress { percent: 100, started: Some(at(5, 8)), finished: Some(at(16, 17)) };
    assert_eq!(try_out(&one).chance_by(at(16, 17)), 1.0);
    assert!(simulate(&five, 400, Duration::from_secs(30), &AtomicBool::new(true)).unwrap().is_none());
}

#[test]
fn speed_10_000_tasks_30_000_links() {
    let p = random_project(&mut Random(1), 10_000, 30_000);
    let began = Instant::now();
    let result = schedule(&p);
    let took = began.elapsed();
    println!("{} links in {took:?}", p.links.len());
    result.unwrap();
    assert!(took < Duration::from_secs(3), "took {took:?}");
}
