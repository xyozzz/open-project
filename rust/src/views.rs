//! Choosing what is on show: filters, columns, bar colours, tags and saved views.

use std::collections::HashSet;

use eframe::egui::{self, Color32};
use engine::{Item, Project, SavedView, Tag, TagId, TagValue, Task, ViewSettings};

use crate::app::App;
use crate::list::Col;
use crate::text::{DATE, read_date};

const PALETTE: [[u8; 3]; 10] = [
    [70, 130, 200],
    [235, 140, 50],
    [80, 165, 90],
    [150, 100, 190],
    [200, 170, 40],
    [60, 170, 175],
    [215, 110, 160],
    [140, 100, 80],
    [110, 120, 135],
    [130, 180, 60],
];

/// The filter's two date boxes, as typed.
#[derive(Default)]
pub struct FilterDates {
    from: String,
    to: String,
}

pub fn is_filtering(s: &ViewSettings) -> bool {
    !s.find.trim().is_empty() || s.critical || !s.tags.is_empty() || s.from.is_some() || s.to.is_some()
}

/// The value a task has for a tag.
pub fn tag_value<'a>(project: &'a Project, task: &Task, tag: TagId) -> Option<&'a TagValue> {
    let id = task.tags.iter().find(|(t, _)| *t == tag)?.1;
    project.tags.iter().find(|t| t.id == tag)?.values.iter().find(|v| v.id == id)
}

/// Finds a tag's value by name, or adds it.
fn value_named(tag: &mut Tag, name: &str) -> u64 {
    if let Some(v) = tag.values.iter().find(|v| v.name.to_lowercase() == name.to_lowercase()) {
        return v.id;
    }
    let id = tag.values.iter().map(|v| v.id).max().unwrap_or(0) + 1;
    let colour = PALETTE[tag.values.len() % PALETTE.len()];
    tag.values.push(TagValue { id, name: name.into(), colour });
    id
}

pub fn set_tag(project: &mut Project, place: usize, tag: TagId, name: &str) {
    let id = match project.tags.iter_mut().find(|t| t.id == tag) {
        Some(tag) if !name.is_empty() => Some(value_named(tag, name)),
        _ => None,
    };
    let task = &mut project.tasks[place];
    task.tags.retain(|(t, _)| *t != tag);
    task.tags.extend(id.map(|id| (tag, id)));
}

/// Views that every project has.
const READY_MADE: [(&str, &[Col]); 3] = [
    ("Planning", &[Col::Name, Col::Duration, Col::Start, Col::Finish, Col::After, Col::Spare]),
    (
        "Progress",
        &[Col::Name, Col::Start, Col::Finish, Col::Done, Col::Started, Col::Finished, Col::Slip],
    ),
    ("Costs", &[Col::Name, Col::Who, Col::Extra, Col::Cost, Col::Spent, Col::Done]),
];

/// The view of a project just opened. Columns that few people need start hidden.
pub fn plain_view() -> ViewSettings {
    let hidden = [
        Col::Calendar,
        Col::Deadline,
        Col::Done,
        Col::Started,
        Col::Finished,
        Col::Slip,
        Col::Who,
        Col::Extra,
        Col::Cost,
        Col::Spent,
        Col::Notes,
        Col::Range,
    ];
    let hidden = hidden.map(Col::key).into();
    ViewSettings { hidden, ..Default::default() }
}

impl App {
    fn matches(&self, task: &Task) -> bool {
        let s = &self.settings;
        let find = s.find.trim().to_lowercase();
        let has_text = |text: &str| text.to_lowercase().contains(&find);
        if !find.is_empty()
            && !has_text(&task.name)
            && !self.project.tags.iter().any(|t| {
                tag_value(&self.project, task, t.id).is_some_and(|v| has_text(&v.name))
            })
        {
            return false;
        }
        // Any of the values ticked for one tag, but something for every tag that has ticks.
        let kinds: HashSet<TagId> = s.tags.iter().map(|(tag, _)| *tag).collect();
        if !kinds.iter().all(|k| task.tags.iter().any(|t| t.0 == *k && s.tags.contains(t))) {
            return false;
        }
        let dates = self.result.as_ref().ok().and_then(|r| r.tasks.get(&task.id));
        let Some(d) = dates else { return !s.critical && s.from.is_none() && s.to.is_none() };
        (!s.critical || d.critical)
            && s.from.is_none_or(|from| d.finish.date() >= from)
            && s.to.is_none_or(|to| d.start.date() <= to)
    }

    /// The lines to show while filtering: tasks that match and the groups they are in.
    pub fn filtered(&self, lines: &[engine::Line]) -> HashSet<usize> {
        let (mut shown, mut place) = (HashSet::new(), 0);
        let mut parents: Vec<usize> = vec![];
        for (i, line) in lines.iter().enumerate() {
            parents.truncate(line.depth);
            match line.item {
                Item::Group(_) => parents.push(i),
                Item::Task(id) => {
                    let task = &self.project.tasks[place];
                    place += 1;
                    if self.keep.contains(&id) || self.matches(task) {
                        shown.insert(i);
                        shown.extend(&parents);
                    }
                }
            }
        }
        shown
    }

    pub fn set_view(&mut self, settings: ViewSettings) {
        self.finish_edit();
        let date = |d: Option<chrono::NaiveDate>| {
            d.map(|d| d.format(DATE).to_string()).unwrap_or_default()
        };
        self.filter_dates = FilterDates { from: date(settings.from), to: date(settings.to) };
        self.settings = settings;
        self.view_changed();
    }

    fn view_changed(&mut self) {
        self.keep.clear();
        let item = self.rows.get(self.cell.row).map(|r| r.item);
        self.refresh_rows();
        let row = self.rows.iter().position(|r| Some(r.item) == item).unwrap_or(0);
        self.select(row, self.cell.col);
        self.scroll = true;
    }

    /// The row of filter boxes under the View buttons.
    pub fn filter_bar(&mut self, ui: &mut egui::Ui) {
        let mut s = self.settings.clone();
        let label = ui.label("Find");
        let find = egui::TextEdit::singleline(&mut s.find).desired_width(130.0);
        ui.add(find.hint_text("name or tag")).labelled_by(label.id);
        ui.checkbox(&mut s.critical, "Only critical")
            .on_hover_text("Tasks with no spare time: if one is late, the whole job is late");

        for (label, typed, date) in [
            ("From", &mut self.filter_dates.from, &mut s.from),
            ("to", &mut self.filter_dates.to, &mut s.to),
        ] {
            let label = ui.label(label);
            let wrong = date.is_none() && !typed.trim().is_empty();
            let mut edit = egui::TextEdit::singleline(typed).desired_width(76.0).hint_text("dd/mm/yyyy");
            if wrong {
                edit = edit.text_color(Color32::RED);
            }
            if ui.add(edit).labelled_by(label.id).changed() {
                *date = read_date(typed);
            }
        }
        for tag in &self.project.tags {
            let ticked = s.tags.iter().filter(|(t, _)| *t == tag.id).count();
            let text = if ticked == 0 { format!("{}: any", tag.name) } else { format!("{}: {ticked}", tag.name) };
            ui.menu_button(text, |ui| {
                if tag.values.is_empty() {
                    ui.weak("No task has this tag yet");
                }
                for value in &tag.values {
                    let entry = (tag.id, value.id);
                    let mut on = s.tags.contains(&entry);
                    if ui.checkbox(&mut on, &value.name).changed() {
                        s.tags.retain(|t| *t != entry);
                        if on {
                            s.tags.push(entry);
                        }
                    }
                }
            });
        }
        if ui.add_enabled(is_filtering(&s), egui::Button::new("Show everything")).clicked() {
            s = ViewSettings {
                hidden: s.hidden,
                colour_by: s.colour_by,
                baseline: s.baseline,
                ..Default::default()
            };
            self.filter_dates = FilterDates::default();
        }
        if s != self.settings {
            self.finish_edit();
            self.settings = s;
            self.view_changed();
        }
    }

    pub fn view_menus(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Columns", |ui| {
            for col in self.all_columns().into_iter().filter(|c| *c != Col::Name) {
                let key = col.key();
                let mut on = !self.settings.hidden.contains(&key);
                if ui.checkbox(&mut on, col.title(&self.project)).changed() {
                    self.finish_edit();
                    self.settings.hidden.retain(|k| *k != key);
                    if !on {
                        self.settings.hidden.push(key);
                        self.select(self.cell.row, Col::Name);
                    }
                }
            }
        });
        ui.menu_button("Saved views", |ui| {
            let mut act = None;
            for (name, columns) in READY_MADE {
                if ui.button(name).clicked() {
                    let mut hidden: Vec<String> = Col::ALWAYS.iter().map(|c| c.key()).collect();
                    hidden.retain(|key| !columns.iter().any(|c| c.key() == *key));
                    let (colour_by, baseline) = (self.settings.colour_by, self.settings.baseline.clone());
                    self.set_view(ViewSettings { hidden, colour_by, baseline, ..Default::default() });
                }
            }
            ui.separator();
            for (i, view) in self.project.views.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.button(&view.name).clicked() {
                        act = Some((i, false));
                    }
                    if ui.small_button("Delete").clicked() {
                        act = Some((i, true));
                    }
                });
            }
            match act {
                Some((i, true)) => self.try_edit(|p| drop(p.views.remove(i))),
                Some((i, false)) => self.set_view(self.project.views[i].settings.clone()),
                None => {}
            }
            if !self.project.views.is_empty() {
                ui.separator();
            }
            ui.horizontal(|ui| {
                let box_ = egui::TextEdit::singleline(&mut self.view_name).desired_width(120.0);
                ui.add(box_.hint_text("Name for this view"));
                let name = self.view_name.trim().to_owned();
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Save this view")).clicked() {
                    self.save_view(name);
                    self.view_name.clear();
                }
            });
        });
    }

    /// Replaces a view that has the same name.
    pub fn save_view(&mut self, name: String) {
        let settings = self.settings.clone();
        self.try_edit(|p| {
            p.views.retain(|v| v.name != name);
            p.views.push(SavedView { name, settings });
        });
    }

    pub fn format_buttons(&mut self, ui: &mut egui::Ui) {
        ui.label("Colour bars by");
        let by = self.settings.colour_by.and_then(|id| self.project.tags.iter().find(|t| t.id == id));
        let text = by.map_or("Critical or not", |t| &t.name).to_owned();
        egui::ComboBox::from_id_salt("colour by").selected_text(text).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.settings.colour_by, None, "Critical or not");
            for tag in &self.project.tags {
                ui.selectable_value(&mut self.settings.colour_by, Some(tag.id), &tag.name);
            }
        });
        ui.label("Compare with");
        let names: Vec<String> = self.project.baselines.iter().map(|b| b.name.clone()).collect();
        let text = self.settings.baseline.clone().unwrap_or("Nothing".into());
        egui::ComboBox::from_id_salt("baseline").selected_text(text).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.settings.baseline, None, "Nothing");
            for name in names {
                ui.selectable_value(&mut self.settings.baseline, Some(name.clone()), name);
            }
        });
        ui.separator();
        if ui.button("Tags…").on_hover_text("Your own labels, such as Trade or Area").clicked() {
            self.tags_open = !self.tags_open;
        }
        if let Some(tag) = by_id(&self.project, self.settings.colour_by) {
            for value in &tag.values {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 2.0, colour(value));
                ui.label(&value.name);
            }
        }
    }

    pub fn tags_window(&mut self, ctx: &egui::Context) {
        if !self.tags_open {
            return;
        }
        let mut open = true;
        let mut tags = self.project.tags.clone();
        egui::Window::new("Tags").open(&mut open).default_width(320.0).default_pos([330.0, 130.0]).show(ctx, |ui| {
            ui.label("A tag is a label you make up, like Trade or Area. Each one is a column in the list: type a value there to use it.");
            ui.separator();
            let mut remove = None;
            for (i, tag) in tags.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut tag.name).desired_width(160.0));
                    if ui.button("Delete tag").clicked() {
                        remove = Some((i, None));
                    }
                });
                ui.indent(tag.id.0, |ui| {
                    for (v, value) in tag.values.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.color_edit_button_srgb(&mut value.colour);
                            ui.add(egui::TextEdit::singleline(&mut value.name).desired_width(140.0));
                            if ui.small_button("Delete").clicked() {
                                remove = Some((i, Some(v)));
                            }
                        });
                    }
                });
                ui.add_space(6.0);
            }
            match remove {
                Some((i, None)) => drop(tags.remove(i)),
                Some((i, Some(v))) => drop(tags[i].values.remove(v)),
                None => {}
            }
            ui.horizontal(|ui| {
                let name = egui::TextEdit::singleline(&mut self.new_tag).desired_width(160.0);
                ui.add(name.hint_text("New tag, like Trade"));
                let name = self.new_tag.trim().to_owned();
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Add tag")).clicked() {
                    tags.push(new_tag(&tags, name));
                    self.new_tag.clear();
                }
            });
        });
        if tags != self.project.tags {
            self.edit_typing("tags", |p| {
                p.tags = tags;
                // Tasks, views and filters forget what was deleted.
                let known: HashSet<(TagId, u64)> =
                    p.tags.iter().flat_map(|t| t.values.iter().map(|v| (t.id, v.id))).collect();
                for task in &mut p.tasks {
                    task.tags.retain(|t| known.contains(t));
                }
            });
        }
        self.tags_open = open;
    }

    /// Drops parts of the view that point at tags which no longer exist.
    pub fn check_view(&mut self) {
        let tags = &self.project.tags;
        let known = |id: TagId| tags.iter().find(|t| t.id == id);
        self.settings.colour_by = self.settings.colour_by.filter(|id| known(*id).is_some());
        self.settings.tags.retain(|(t, v)| known(*t).is_some_and(|t| t.values.iter().any(|x| x.id == *v)));
        let baselines = &self.project.baselines;
        let real = |name: &String| baselines.iter().any(|b| b.name == *name);
        self.settings.baseline = self.settings.baseline.take().filter(real);
        if matches!(self.cell.col, Col::Tag(id) if known(id).is_none()) {
            self.cell.col = Col::Name;
        }
    }

    pub fn tag_colour(&self, task: &Task) -> Option<Color32> {
        let tag = self.settings.colour_by?;
        Some(tag_value(&self.project, task, tag).map_or(Color32::from_gray(170), colour))
    }
}

fn colour(value: &TagValue) -> Color32 {
    let [r, g, b] = value.colour;
    Color32::from_rgb(r, g, b)
}

fn by_id(project: &Project, id: Option<TagId>) -> Option<&Tag> {
    project.tags.iter().find(|t| Some(t.id) == id)
}

pub fn new_tag(tags: &[Tag], name: String) -> Tag {
    let id = TagId(tags.iter().map(|t| t.id.0).max().unwrap_or(0) + 1);
    Tag { id, name, values: vec![] }
}

#[cfg(test)]
mod tests {
    use egui_kittest::{Harness, kittest::Queryable};

    use super::*;
    use crate::app::tests::{click, menu, start};
    use crate::files::tests::TempDir;

    fn tagged(dir: &TempDir) -> Harness<'static, App> {
        let mut h = start(dir);
        menu(&mut h, "Open example");
        let app = h.state_mut();
        app.edit(|p| {
            p.tags.push(new_tag(&p.tags, "Trade".into()));
            p.tags.push(new_tag(&p.tags, "Area".into()));
            for (place, name) in [(1, "Groundworks"), (2, "Joiner"), (3, "joiner"), (4, "Gardener")] {
                set_tag(p, place, TagId(1), name);
            }
            set_tag(p, 3, TagId(2), "Upstairs");
        })
        .unwrap();
        app.select(1, Col::Name);
        app.anchor = 3;
        app.new_group();
        app.finish_edit();
        h.run_steps(3);
        h
    }
    fn shown(h: &Harness<App>) -> Vec<String> {
        let app = h.state();
        (0..app.rows.len()).map(|r| app.cell_text(r, Col::Name)).collect()
    }

    #[test]
    fn typing_in_a_tag_column_makes_and_reuses_values() {
        let dir = TempDir::new("views-tags");
        let mut h = tagged(&dir);
        let p = &h.state().project;
        assert_eq!(p.tags[0].values.len(), 3, "Joiner and joiner are the same");
        assert_eq!(p.tasks[2].tags, p.tasks[3].tags[..1]);
        assert_ne!(p.tags[0].values[0].colour, p.tags[0].values[1].colour);
        h.state_mut().edit(|p| set_tag(p, 2, TagId(1), "")).unwrap();
        assert!(h.state().project.tasks[2].tags.is_empty());
        assert_eq!(h.state().cell_text(4, Col::Tag(TagId(1))), "Joiner");
        assert_eq!(h.state().cell_text(4, Col::Tag(TagId(2))), "Upstairs");
    }

    #[test]
    fn filters_show_matches_with_their_groups() {
        let dir = TempDir::new("views-filter");
        let mut h = tagged(&dir);
        let all = shown(&h).len();
        let joiner = h.state().project.tasks[2].tags[0];
        let upstairs = h.state().project.tasks[3].tags[1];
        let mut check = |s: ViewSettings, names: &[&str]| {
            h.state_mut().set_view(s);
            h.run_steps(2);
            assert_eq!(shown(&h), names);
        };
        let s = ViewSettings::default;
        check(ViewSettings { find: " ROOF".into(), ..s() }, &["New group", "Roof"]);
        check(ViewSettings { find: "garden".into(), ..s() }, &["Garden"]);
        check(ViewSettings { tags: vec![joiner], ..s() }, &["New group", "Frame", "Roof"]);
        check(ViewSettings { tags: vec![joiner, upstairs], ..s() }, &["New group", "Roof"]);
        check(ViewSettings { find: "nothing like it".into(), ..s() }, &[]);
        check(
            ViewSettings { critical: true, ..s() },
            &["Site setup", "New group", "Foundations", "Frame", "Roof", "Handover"],
        );
        let start = h.state().project.start.date();
        let to = Some(start + chrono::Days::new(2));
        h.state_mut().set_view(ViewSettings { from: to, to, ..s() });
        assert_eq!(shown(&h), ["New group", "Foundations", "Garden"]);
        h.state_mut().set_view(s());
        assert_eq!(shown(&h).len(), all);
    }

    #[test]
    fn a_filter_never_lets_hidden_tasks_be_changed_by_accident() {
        let dir = TempDir::new("views-safe");
        let mut h = tagged(&dir);
        let joiner = h.state().project.tasks[2].tags[0];
        h.state_mut().set_view(ViewSettings { find: "ar".into(), ..Default::default() });
        assert_eq!(shown(&h), ["Garden"]);
        h.state_mut().set_view(ViewSettings { tags: vec![joiner], ..Default::default() });
        let before = h.state().project.clone();
        let app = h.state_mut();
        app.select(0, Col::Name); // the group, which also holds the hidden Foundations
        app.delete_task();
        app.move_task(true);
        app.new_group();
        assert_eq!(app.project, before);
        assert!(app.notice.as_ref().unwrap().contains("Show everything"));
        app.select(1, Col::Name);
        app.anchor = 2;
        app.delete_task();
        assert_eq!(app.project.tasks.len(), 4, "only the two on show");

        // A new task stays in sight even though it does not match.
        app.set_view(ViewSettings { find: "garden".into(), ..Default::default() });
        app.select(0, Col::Name);
        app.insert_task();
        app.finish_edit();
        assert_eq!(shown(&h), ["New task", "Garden"]);
    }

    #[test]
    fn saved_views_and_the_tags_window() {
        let dir = TempDir::new("views-saved");
        let mut h = tagged(&dir);
        let joiner = h.state().project.tasks[2].tags[0];
        let settings = ViewSettings {
            tags: vec![joiner],
            hidden: vec![Col::Spare.key(), Col::Tag(TagId(2)).key()],
            colour_by: Some(TagId(1)),
            ..Default::default()
        };
        h.state_mut().set_view(settings.clone());
        h.state_mut().save_view("Joiners".into());
        h.state_mut().set_view(ViewSettings::default());
        let path = dir.0.join("views.oplan");
        crate::files::save(&path, &h.state().project).unwrap();
        h.state_mut().open(&path);
        assert_eq!(h.state().settings, plain_view());
        click(&mut h, "View");
        click(&mut h, "Saved views");
        click(&mut h, "Joiners");
        assert_eq!(h.state().settings, settings);
        h.run_steps(3);
        assert!(h.query_by_label("Spare time").is_none() && h.query_by_label("Trade").is_some());

        click(&mut h, "Format");
        click(&mut h, "Tags…");
        h.run_steps(3);
        h.get_all_by_label("Delete tag").next().unwrap().click();
        h.run_steps(4);
        let app = h.state();
        assert_eq!(app.project.tags.len(), 1);
        assert!(app.project.tasks.iter().all(|t| t.tags.iter().all(|t| t.0 == TagId(2))));
        assert_eq!((app.settings.colour_by, app.settings.tags.len()), (None, 0));
    }
}
