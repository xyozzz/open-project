//! The BIM tab: a 3D model of the building, with its parts joined to the tasks that build them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use bim::{Camera, Model, Picture, render};
use chrono::NaiveDate;
use eframe::egui::{self, Color32, PointerButton, Sense, vec2};
use engine::{Item, TaskId};

use crate::app::App;
use crate::text::DATE;

/// Stands for the model that comes with the app, as it has no file.
pub const EXAMPLE: &str = "(example house)";
const PICKED: [u8; 3] = [255, 205, 40];
const BUILDING_NOW: [u8; 3] = [245, 130, 40];
const OF_TASK: [u8; 3] = [70, 130, 220];

type Loaded = Result<Model, String>;

#[derive(Default)]
pub struct Building {
    /// The file that `model` came from, or that could not be read.
    from: Option<String>,
    loading: Option<Receiver<Loaded>>,
    model: Option<Arc<Model>>,
    problem: Option<String>,
    camera: Option<Camera>,
    /// Places of the clicked parts.
    picked: HashSet<usize>,
    /// The places of the tasks that build each part. Worked out again after an edit.
    pub owners: Option<Vec<Vec<usize>>>,
    /// Show the building as it will be on a day, counted from the start of the job.
    by_date: bool,
    day: i64,
    playing: Option<Instant>,
    picture: Option<Drawn>,
}

struct Drawn {
    camera: Camera,
    colours: Vec<Option<[u8; 3]>>,
    picture: Picture,
    texture: egui::TextureHandle,
    took: Duration,
}

/// The file itself, or one with the same name beside the project, as folders get moved.
fn find(file: &str, project: Option<&Path>) -> PathBuf {
    let path = PathBuf::from(file);
    // A project made on Windows has \ in its paths, which Linux does not split on.
    let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
    match project.and_then(|p| p.parent()).map(|folder| folder.join(name)) {
        Some(beside) if !path.exists() && beside.exists() => beside,
        _ => path,
    }
}

impl App {
    pub fn use_model(&mut self, path: &Path) {
        let file = path.to_string_lossy().into_owned();
        self.building.from = None; // read it again even if it is the same file
        self.try_edit(|p| p.model = Some(file));
    }

    /// Starts or finishes reading the project's model, away from the screen as it can be slow.
    fn load_model(&mut self, ctx: &egui::Context) {
        if self.building.from != self.project.model {
            let old = std::mem::take(&mut self.building);
            self.building = Building { by_date: old.by_date, from: self.project.model.clone(), ..Default::default() };
            if let Some(file) = self.project.model.clone() {
                let (send, answer) = channel();
                let (path, ctx) = (find(&file, self.path.as_deref()), ctx.clone());
                std::thread::spawn(move || {
                    let model = if file == EXAMPLE {
                        Model::read(include_bytes!("../fixtures/house.ifc"))
                    } else {
                        let bytes = std::fs::read(&path).map_err(|e| e.to_string());
                        bytes.and_then(|b| Model::read(&b))
                    };
                    let _ = send.send(model.map_err(|e| format!("Could not open {}: {e}", path.display())));
                    ctx.request_repaint();
                });
                self.building.loading = Some(answer);
            }
        }
        let b = &mut self.building;
        if let Some(answer) = &b.loading {
            match answer.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(Ok(model)) => {
                    b.camera = Some(Camera::around(&model));
                    b.model = Some(Arc::new(model));
                }
                Ok(Err(e)) => b.problem = Some(e),
                Err(TryRecvError::Disconnected) => b.problem = Some("The model could not be read".into()),
            }
            b.loading = None;
        }
    }

    fn work_out_owners(&mut self) {
        let Some(model) = self.building.model.clone().filter(|_| self.building.owners.is_none()) else { return };
        let places: HashMap<&str, usize> =
            model.parts.iter().enumerate().map(|(i, p)| (p.id.as_str(), i)).collect();
        let mut owners = vec![vec![]; model.parts.len()];
        for (task, t) in self.project.tasks.iter().enumerate() {
            for part in t.parts.iter().filter_map(|id| places.get(id.as_str())) {
                owners[*part].push(task);
            }
        }
        self.building.owners = Some(owners);
    }

    /// The first and last days of the job.
    fn job_days(&self) -> Option<(NaiveDate, NaiveDate)> {
        let s = self.result.as_ref().ok()?;
        let first = s.tasks.values().map(|t| t.start.date()).min()?;
        Some((first, s.finish.date().max(first)))
    }

    /// Each part's colour, or nothing if it is not built yet.
    fn part_colours(&self, model: &Model) -> Vec<Option<[u8; 3]>> {
        let b = &self.building;
        let time = self.job_days().filter(|_| b.by_date).map(|(first, _)| {
            (first + chrono::TimeDelta::days(b.day)).and_hms_opt(23, 59, 0).unwrap_or_default()
        });
        let schedule = self.result.as_ref().ok();
        let selected = self.task_on(self.cell.row);
        let none = vec![];
        let colour = |(i, part): (usize, &bim::Part)| {
            let tasks = b.owners.as_ref().and_then(|o| o.get(i)).unwrap_or(&none);
            let dates = |t: &usize| schedule.and_then(|s| s.tasks.get(&self.project.tasks[*t].id));
            let mut colour = part.colour;
            if let Some(time) = time.filter(|_| !tasks.is_empty()) {
                if !tasks.iter().filter_map(dates).any(|d| d.start <= time) {
                    return None;
                }
                if !tasks.iter().filter_map(dates).all(|d| d.finish <= time) {
                    colour = BUILDING_NOW;
                }
            } else if selected.is_some_and(|s| tasks.contains(&s)) {
                colour = OF_TASK;
            }
            Some(if b.picked.contains(&i) { PICKED } else { colour })
        };
        model.parts.iter().enumerate().map(colour).collect()
    }

    pub fn building_buttons(&mut self, ui: &mut egui::Ui) {
        self.load_model(ui.ctx());
        self.work_out_owners();
        if ui.button("Open model…").on_hover_text("An IFC file, which any building design program can make").clicked() {
            self.pick_model(ui.ctx());
        }
        let Some(model) = self.building.model.clone() else { return };
        ui.separator();
        let picked = self.building.picked.len();
        if ui.add_enabled(picked == 1, egui::Button::new("Pick all like this")).on_hover_text("The same kind of part on the same floor").clicked()
            && let Some(one) = self.building.picked.iter().next().map(|i| &model.parts[*i])
        {
            let same = |p: &bim::Part| p.kind == one.kind && p.storey == one.storey;
            let all = model.parts.iter().enumerate().filter(|(_, p)| same(p));
            self.building.picked = all.map(|(i, _)| i).collect();
        }
        let task = self.task_on(self.cell.row);
        let help = "The selected task in the list builds the picked parts";
        if ui.add_enabled(picked > 0 && task.is_some(), egui::Button::new("Join to task")).on_hover_text(help).clicked() {
            self.join_parts(task);
        }
        if ui.add_enabled(picked > 0, egui::Button::new("Take off tasks")).clicked() {
            self.join_parts(None);
        }
        ui.separator();
        let Some((first, last)) = self.job_days() else { return };
        ui.checkbox(&mut self.building.by_date, "Show on a day");
        if self.building.by_date {
            let days = (last - first).num_days();
            self.building.day = self.building.day.clamp(0, days);
            let slider = egui::Slider::new(&mut self.building.day, 0..=days).show_value(false);
            if ui.add(slider).changed() {
                self.building.playing = None;
            }
            let date = first + chrono::TimeDelta::days(self.building.day);
            ui.strong(date.format(DATE).to_string());
            let playing = self.building.playing.is_some();
            if ui.button(if playing { "Stop" } else { "Play" }).clicked() {
                self.building.playing = (!playing).then(Instant::now);
                if !playing && self.building.day == days {
                    self.building.day = 0;
                }
            }
        }
    }

    /// Joins the picked parts to one task, and to no others.
    pub fn join_parts(&mut self, task: Option<usize>) {
        let Some(model) = self.building.model.clone() else { return };
        let ids: HashSet<&str> = self.building.picked.iter().map(|i| model.parts[*i].id.as_str()).collect();
        self.finish_edit();
        self.try_edit(|p| {
            for t in &mut p.tasks {
                t.parts.retain(|id| !ids.contains(id.as_str()));
            }
            if let Some(task) = task {
                let mut ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
                ids.sort();
                p.tasks[task].parts.extend(ids);
            }
        });
        if self.notice.is_none() || task.is_some() {
            let count = ids.len();
            self.notice = Some(match task {
                Some(t) => format!("\"{}\" builds {count} more parts", self.project.tasks[t].name),
                None => format!("Took {count} parts off their tasks"),
            });
        }
    }

    pub fn building_view(&mut self, ui: &mut egui::Ui) {
        self.load_model(ui.ctx());
        self.work_out_owners();
        let area = ui.max_rect();
        let Some(model) = self.building.model.clone() else {
            ui.centered_and_justified(|ui| {
                if self.building.loading.is_some() {
                    ui.label("Reading the model…");
                } else if let Some(problem) = &self.building.problem {
                    ui.label(format!("{problem}\nIf the file has moved, press Open model… to find it."));
                } else {
                    ui.weak("Press Open model… to see the building in 3D and watch it being built.");
                }
            });
            return;
        };
        let days = self.job_days().map_or(0, |(a, b)| (b - a).num_days());
        let b = &mut self.building;
        // The whole job takes about 15 seconds to play.
        let pause = Duration::from_millis((15_000 / (days + 1)).clamp(30, 400) as u64);
        if let Some(last) = b.playing.filter(|_| b.by_date) {
            if last.elapsed() >= pause {
                b.day += (last.elapsed().as_millis() / pause.as_millis()) as i64;
                b.playing = (b.day < days).then(Instant::now);
                b.day = b.day.min(days);
            }
            ui.ctx().request_repaint_after(pause);
        }

        let response = ui.interact(area, ui.scope_id().with("building"), Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Canvas, true, "Building"));
        let mut camera = b.camera.unwrap_or(Camera::around(&model));
        let drag = response.drag_delta();
        let sideways = response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Middle)
            || ui.input(|i| i.modifiers.shift);
        if drag != egui::Vec2::ZERO && sideways {
            let [right, up, _] = camera.directions();
            let step = camera.distance / (area.height().min(area.width()) * 1.1).max(1.0);
            camera.target =
                std::array::from_fn(|i| camera.target[i] + (up[i] * drag.y - right[i] * drag.x) * step);
        } else if drag != egui::Vec2::ZERO {
            camera.around -= drag.x * 0.008;
            camera.up = (camera.up + drag.y * 0.008).clamp(-0.3, 1.55);
        }
        if response.contains_pointer() && ui.is_enabled() {
            let wheel = ui.input(|i| i.smooth_scroll_delta().y + (i.zoom_delta() - 1.0) * 300.0);
            let size = model.radius();
            camera.distance = (camera.distance * (-wheel * 0.002).exp()).clamp(size * 0.05, size * 10.0);
        }
        b.camera = Some(camera);

        // A big model is drawn roughly while it moves, and sharply when it stops.
        let slow = b.picture.as_ref().is_some_and(|p| p.took > Duration::from_millis(45));
        let moving = response.dragged() && slow;
        let detail = if moving { 0.4 } else { ui.ctx().pixels_per_point().min(1.5) };
        let size = |v: f32| ((v * detail) as usize).clamp(1, 1800);
        let (width, height) = (size(area.width()), size(area.height()));
        if moving {
            ui.ctx().request_repaint(); // to notice when it stops
        }
        let colours = self.part_colours(&model);
        let same = |d: &Drawn| {
            (d.camera, d.picture.width, d.picture.height) == (camera, width, height) && d.colours == colours
        };
        if !self.building.picture.as_ref().is_some_and(same) {
            let began = Instant::now();
            let sky = if ui.visuals().dark_mode { [38, 42, 48] } else { [232, 239, 246] };
            let picture = render(&model, &camera, width, height, sky, |i| colours[i]);
            let pixels = picture.pixels.iter().map(|c| Color32::from_rgb(c[0], c[1], c[2])).collect();
            let image = egui::ColorImage::new([width, height], pixels);
            let took = began.elapsed().mul_f32((1.0 / detail).powi(2).min(6.0));
            let texture = match self.building.picture.take() {
                Some(mut old) => {
                    old.texture.set(image, egui::TextureOptions::LINEAR);
                    old.texture
                }
                None => ui.ctx().load_texture("building", image, egui::TextureOptions::LINEAR),
            };
            self.building.picture = Some(Drawn { camera, colours, picture, texture, took });
        }
        let Some(drawn) = &self.building.picture else { return };
        let whole = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
        ui.painter().image(drawn.texture.id(), area, whole, Color32::WHITE);

        let part_at = |p: egui::Pos2| {
            let at = (p - area.min) / area.size();
            drawn.picture.part_at((at.x * width as f32) as usize, (at.y * height as f32) as usize)
        };
        let under = response.hover_pos().filter(|_| !response.dragged()).and_then(part_at);
        let clicked = response.clicked().then(|| response.interact_pointer_pos().and_then(part_at));
        if let Some(i) = under {
            let part = &model.parts[i];
            let tasks = self.building.owners.as_ref().map(|o| o[i].clone()).unwrap_or_default();
            let names: Vec<&str> = tasks.iter().map(|t| self.project.tasks[*t].name.as_str()).collect();
            let builds = if names.is_empty() { "No task builds it yet".into() } else { format!("Built by: {}", names.join(", ")) };
            let floor = if part.storey.is_empty() { String::new() } else { format!(", {}", part.storey) };
            response.clone().on_hover_text_at_pointer(format!("{}\n{}{floor}\n{builds}", part.name, part.kind));
        }
        let left_out = if model.skipped > 0 { format!(". {} shapes could not be drawn", model.skipped) } else { String::new() };
        let hint = format!(
            "{} parts, {} picked. Drag turns, right-drag moves, wheel zooms, Ctrl+click picks more{left_out}",
            model.parts.len(),
            self.building.picked.len()
        );
        let font = egui::FontId::proportional(12.0);
        let grey = ui.visuals().text_color().gamma_multiply(0.7);
        ui.painter().text(area.left_bottom() + vec2(8.0, -6.0), egui::Align2::LEFT_BOTTOM, hint, font, grey);

        if let Some(part) = clicked {
            let more = ui.input(|i| i.modifiers.command);
            self.pick_part(part, more);
        }
    }

    /// Picks a part and selects the task that builds it.
    fn pick_part(&mut self, part: Option<usize>, more: bool) {
        let b = &mut self.building;
        match part {
            Some(i) if more => {
                if !b.picked.remove(&i) {
                    b.picked.insert(i);
                }
            }
            _ => b.picked = part.into_iter().collect(),
        }
        let task: Option<TaskId> = part
            .filter(|_| !more)
            .and_then(|i| b.owners.as_ref()?.get(i)?.first().map(|t| self.project.tasks[*t].id));
        if let Some(id) = task {
            self.finish_edit();
            if let Some(row) = self.rows.iter().position(|r| r.item == Item::Task(id)) {
                self.select(row, self.cell.col);
                self.scroll = true;
            }
        }
    }
}

#[cfg(test)]
impl Building {
    pub fn show_day(&mut self, day: i64) {
        self.day = day;
    }
}

#[cfg(test)]
pub mod tests {
    use egui_kittest::Harness;

    use super::*;
    use crate::app::tests::{click, menu, start};
    use crate::files::tests::TempDir;

    pub fn wait_for_model(h: &mut Harness<App>) {
        for _ in 0..400 {
            h.step();
            if h.state().building.picture.is_some() || h.state().building.problem.is_some() {
                return h.run_steps(3);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the model was never ready");
    }

    #[test]
    fn both_example_houses_get_built() {
        for example in ["Open example", "Open bigger example"] {
            gets_built(example);
        }
    }

    fn gets_built(example: &str) {
        let dir = TempDir::new("building");
        let mut h = start(&dir);
        menu(&mut h, example);
        click(&mut h, "BIM");
        wait_for_model(&mut h);
        let app = h.state();
        let model = app.building.model.clone().unwrap();
        let owners = app.building.owners.as_ref().unwrap();
        let free: Vec<&str> =
            model.parts.iter().zip(owners).filter(|(_, o)| o.is_empty()).map(|(p, _)| p.name.as_str()).collect();
        assert!(free.is_empty(), "no task builds {free:?}");

        // Nothing at first, everything at the end, and only ever more in between.
        let mut before = 0;
        let days = app.job_days().map(|(a, b)| (b - a).num_days()).unwrap();
        h.state_mut().building.by_date = true;
        for day in 0..=days {
            let app = h.state_mut();
            app.building.day = day;
            let shown = app.part_colours(&model).iter().flatten().count();
            assert!(shown >= before && (day > 0 || shown == 0), "day {day}");
            before = shown;
        }
        assert_eq!(before, model.parts.len());
        let colours = h.state().part_colours(&model);
        assert!(model.parts.iter().zip(colours).all(|(p, c)| c == Some(p.colour)), "all finished");
        h.state_mut().building.day = 0;
        h.run_steps(2);
        click(&mut h, "Play");
        for _ in 0..80 {
            h.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(h.state().building.day > 0);
        click(&mut h, "Stop");
    }

    #[test]
    fn parts_are_picked_and_joined_to_tasks() {
        let dir = TempDir::new("building-join");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        h.state_mut().try_edit(|p| p.tasks.iter_mut().for_each(|t| t.parts.clear()));
        std::fs::write(dir.0.join("h.ifc"), include_bytes!("../fixtures/house.ifc")).unwrap();
        h.state_mut().use_model(&dir.0.join("h.ifc"));
        click(&mut h, "BIM");
        wait_for_model(&mut h);
        let model = h.state().building.model.clone().unwrap();
        let wall = model.parts.iter().position(|p| p.name == "South wall").unwrap();
        h.state_mut().pick_part(Some(wall), false);
        h.state_mut().select(2, crate::list::Col::Name);
        click(&mut h, "Pick all like this");
        assert_eq!(h.state().building.picked.len(), 5, "the walls of that floor");
        click(&mut h, "Join to task");
        assert_eq!(h.state().project.tasks[2].parts.len(), 5);

        // Clicking one of them later finds the task again.
        h.state_mut().select(0, crate::list::Col::Name);
        h.state_mut().pick_part(Some(wall), false);
        assert_eq!(h.state().cell.row, 2);
        h.run_steps(3);
        click(&mut h, "Take off tasks");
        assert_eq!(h.state().project.tasks[2].parts.len(), 4);
        h.state_mut().step_back();
        h.state_mut().step_back();
        assert!(h.state().project.tasks[2].parts.is_empty());

        // The project and its model are moved to another folder together.
        assert_eq!(find("/gone/h.ifc", Some(&dir.0.join("job.oplan"))), dir.0.join("h.ifc"));
        assert_eq!(find(r"C:\gone\h.ifc", Some(&dir.0.join("job.oplan"))), dir.0.join("h.ifc"));
        h.state_mut().use_model(Path::new("/nowhere/x.ifc"));
        wait_for_model(&mut h);
        assert!(h.state().building.problem.as_ref().unwrap().contains("Could not open"));
    }
}
