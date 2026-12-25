// Stops a console window opening behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod building;
mod calendars;
mod chart;
mod files;
mod list;
mod merge;
mod mistakes;
mod money;
mod msproject;
mod people;
mod phone;
mod print;
mod progress;
mod risk;
mod sheet;
mod text;
mod views;

use chrono::{Days, Local, NaiveDate, NaiveTime};
use eframe::egui;
use engine::{Calendar, CalendarId, Link, LinkKind, Project, Task, TaskId};

fn blank(name: &str, start: NaiveDate) -> Project {
    Project {
        name: name.into(),
        start: start.and_time(NaiveTime::from_hms_opt(8, 0, 0).expect("a valid time")),
        required_finish: None,
        default_calendar: CalendarId(1),
        calendars: vec![(CalendarId(1), Calendar::standard())],
        groups: vec![],
        tasks: vec![],
        links: vec![],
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

fn new_project() -> Project {
    blank("New project", Local::now().date_naive())
}

/// A small house, starting next Monday.
fn example() -> Project {
    let today = Local::now().date_naive();
    let monday = today.week(chrono::Weekday::Mon).first_day() + Days::new(7);
    let mut project = blank("Small House", monday);
    let day = Calendar::standard().day_minutes;
    let tasks = [
        ("Site setup", 2),
        ("Foundations", 5),
        ("Frame", 4),
        ("Roof", 3),
        ("Garden", 3),
        ("Handover", 0),
    ];
    project.tasks =
        (1..).zip(tasks).map(|(i, (name, days))| Task::new(TaskId(i), name, days * day)).collect();
    project.links = [(1, 2), (2, 3), (3, 4), (1, 5), (4, 6), (5, 6)]
        .map(|(a, b)| Link::new(TaskId(a), TaskId(b), LinkKind::FinishToStart))
        .into();
    let who = [
        "Builder x2, Digger",
        "Builder x2, Digger, Concrete x12",
        "Joiner x2",
        "Joiner x2",
        "Builder",
    ];
    for (place, text) in who.into_iter().enumerate() {
        let wanted = people::read_resources(&project, text).expect("written properly");
        people::set_resources(&mut project, place, wanted);
    }
    for r in &mut project.resources {
        (r.kind, r.rate) = match r.name.as_str() {
            "Digger" => (engine::ResourceKind::Machine, 250.0),
            "Concrete" => (engine::ResourceKind::Material, 110.0),
            "Joiner" => (r.kind, 220.0),
            _ => (r.kind, 180.0),
        };
    }
    project.tasks[3].cost = 2400.0; // tiles at a fixed price

    // The same house as in the bigger example, whose tasks say what each part belongs to.
    project.model = Some(building::EXAMPLE.into());
    for task in files::big_example().expect("tested").tasks {
        let place = match task.name.as_str() {
            "Pour foundations" | "Drains" | "Ground floor slab" => 1,
            "Roof timbers" | "Roof tiles" => 3,
            "Garden and fences" | "Driveway" => 4,
            _ => 2,
        };
        project.tasks[place].parts.extend(task.parts);
    }
    project
}

fn main() -> eframe::Result {
    const ID: &str = "open-project";
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_app_id(ID).with_inner_size([1300.0, 750.0]),
        ..Default::default()
    };
    eframe::run_native(
        ID,
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_theme(egui::Theme::Light);
            let dir = eframe::storage_dir(ID).unwrap_or_else(|| std::env::temp_dir().join(ID));
            let mut app = app::App::new(dir);
            if let Some(path) = std::env::args_os().nth(1) {
                app.open(path.as_ref());
            }
            Ok(Box::new(app))
        }),
    )
}
