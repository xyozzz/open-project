//! The risk window: how likely each finish date is.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, pos2, vec2};
use engine::risk::{Risk, range, simulate};
use engine::{Error, TaskId};

use crate::app::App;
use crate::chart::NORMAL;
use crate::text::{DATE, Units, explain, read_duration, show_duration};

const TRIES: usize = 1000;

#[derive(Default)]
pub enum Answer {
    #[default]
    None,
    Working(Receiver<Result<Option<Risk>, Error>>, Arc<AtomicBool>),
    Ready(Risk),
    Failed(String),
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Answer::Working(_, stop) = self {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl App {
    /// "4d to 8d", or nothing if the task uses the same share as the rest.
    pub fn show_range(&self, place: usize) -> String {
        let task = &self.project.tasks[place];
        let units = Units::of(&self.project, task.calendar);
        let text = |(a, b)| format!("{} to {}", show_duration(a as i64, units), show_duration(b as i64, units));
        task.range.map(text).unwrap_or_default()
    }

    pub fn type_range(&mut self, place: usize, text: &str) -> Result<(), String> {
        let units = Units::of(&self.project, self.project.tasks[place].calendar);
        let range = if text.is_empty() {
            None
        } else {
            let (best, worst) = text.split_once("to").or(text.split_once('-')).unzip();
            let read = |t: Option<&str>| read_duration(t?, units);
            let range = read(best).zip(read(worst)).ok_or("Type the shortest and longest, like 4d to 8d")?;
            if range.0 > range.1 {
                return Err("Put the shortest first, like 4d to 8d".into());
            }
            Some(range)
        };
        self.edit(|p| p.tasks[place].range = range)
    }

    fn start_risk(&mut self, ctx: &egui::Context) {
        let (send, answer) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (project, ctx, stop_too) = (self.project.clone(), ctx.clone(), stop.clone());
        std::thread::spawn(move || {
            let _ = send.send(simulate(&project, TRIES, Duration::from_secs(10), &stop_too));
            ctx.request_repaint();
        });
        self.risk = Answer::Working(answer, stop);
    }

    pub fn risk_window(&mut self, ctx: &egui::Context) {
        if !self.risk_open {
            self.risk = Answer::None;
            return;
        }
        if let Answer::Working(answer, _) = &self.risk {
            self.risk = match answer.try_recv() {
                Err(TryRecvError::Empty) => std::mem::take(&mut self.risk),
                Ok(Ok(Some(risk))) => Answer::Ready(risk),
                Ok(Ok(None)) => Answer::None,
                Ok(Err(e)) => Answer::Failed(explain(&e, &self.project)),
                Err(TryRecvError::Disconnected) => Answer::Failed("Something went wrong".into()),
            };
        } else if matches!(self.risk, Answer::None) && self.project.tasks.iter().any(|t| t.duration > 0) {
            self.start_risk(ctx);
        }

        let (mut open, mut go, mut guess) = (true, None, self.project.guess);
        let window = egui::Window::new("How likely is the finish date?").open(&mut open);
        window.default_width(480.0).resizable(false).default_pos([440.0, 110.0]).show(ctx, |ui| {
            ui.label(format!("The job is played out up to {TRIES} times, with tasks taking less or more time."));
            ui.horizontal(|ui| {
                ui.label("Most tasks take between");
                ui.add(egui::DragValue::new(&mut guess.0).range(10..=100).suffix("%"));
                ui.label("and");
                ui.add(egui::DragValue::new(&mut guess.1).range(100..=500).suffix("%"));
                ui.label("of the planned time");
            });
            ui.weak("For one task, show the column \"Could take\" (View tab, Columns) and type 4d to 8d");
            ui.separator();
            match &self.risk {
                Answer::None => drop(ui.weak("Add some tasks first")),
                Answer::Failed(e) => drop(ui.label(e)),
                Answer::Working(..) => drop(ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Playing it out…");
                })),
                Answer::Ready(risk) => go = self.show_risk(ui, risk),
            }
        });
        self.risk_open = open;
        if guess != self.project.guess {
            self.edit_typing("guess", |p| p.guess = guess);
        }
        if let Some(id) = go {
            self.go_to(id);
        }
    }

    /// Returns the task that was clicked, if any.
    fn show_risk(&self, ui: &mut egui::Ui, risk: &Risk) -> Option<TaskId> {
        let percent = |share: f64| format!("{:.0}%", share * 100.0);
        egui::Grid::new("risk").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            ui.label(format!("Chance to finish by the plan's date, {}", risk.planned.format(DATE)));
            ui.strong(percent(risk.chance_by(risk.planned)));
            ui.end_row();
            if let Some(limit) = self.project.required_finish {
                ui.label(format!("Chance to finish by {}, when it must", limit.format(DATE)));
                ui.strong(percent(risk.chance_by(limit)));
                ui.end_row();
            }
            for (name, share) in [("Even chance (50%)", 0.5), ("Fairly safe (80%)", 0.8), ("Very safe (95%)", 0.95)] {
                ui.label(name);
                ui.strong(risk.date_with_chance(share).format(DATE).to_string());
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        draw_dates(ui, risk);
        ui.add_space(6.0);

        let mut order: Vec<usize> = (0..self.project.tasks.len()).collect();
        order.retain(|i| {
            let (best, worst) = range(&self.project, &self.project.tasks[*i]);
            risk.critical[*i] > 0 && worst > best && self.project.tasks[*i].progress.percent < 100
        });
        // What can add the most time, and how often that delays the whole job.
        let weight = |i: usize| {
            let t = &self.project.tasks[i];
            (range(&self.project, t).1 - t.duration) as u64 * risk.critical[i] as u64
        };
        order.sort_by_key(|i| std::cmp::Reverse(weight(*i)));
        let mut go = None;
        if !order.is_empty() {
            ui.strong("Watch these the most");
            ui.weak("How often being late there makes the whole job late");
        }
        for i in order.into_iter().take(8) {
            let task = &self.project.tasks[i];
            ui.horizontal(|ui| {
                if ui.link(&task.name).clicked() {
                    go = Some(task.id);
                }
                ui.weak(percent(risk.critical[i] as f64 / risk.finishes.len() as f64));
            });
        }
        go
    }
}

/// How many tries finished in each stretch of time.
fn draw_dates(ui: &mut egui::Ui, risk: &Risk) {
    let (rect, response) = ui.allocate_exact_size(vec2(460.0, 130.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let (first, last) = (risk.finishes[0].date(), risk.finishes[risk.finishes.len() - 1].date());
    let days = (last - first).num_days() + 1;
    let step = (days + 39) / 40; // at most 40 bars
    let bars = ((days + step - 1) / step) as usize;
    let mut counts = vec![0usize; bars];
    for f in &risk.finishes {
        counts[((f.date() - first).num_days() / step) as usize] += 1;
    }
    let most = counts.iter().copied().max().unwrap_or(1).max(1) as f32;
    let floor = rect.bottom() - 18.0;
    let wide = (rect.width() / bars as f32).min(40.0);
    let safe = risk.date_with_chance(0.8).date();
    for (i, count) in counts.iter().enumerate() {
        let x = rect.left() + i as f32 * wide;
        let height = *count as f32 / most * (floor - rect.top() - 4.0);
        let start = first + chrono::TimeDelta::days(i as i64 * step);
        let colour = if start <= safe { NORMAL } else { Color32::from_rgb(235, 140, 50) };
        let bar = Rect::from_min_max(pos2(x + 1.0, floor - height), pos2(x + wide - 1.0, floor));
        painter.rect_filled(bar, 0.0, colour);
        let hovered = response.hover_pos().is_some_and(|p| p.x >= x && p.x < x + wide);
        if hovered {
            let end = start + chrono::TimeDelta::days(step - 1);
            let text = format!("{} to {}: {count} of {}", start.format(DATE), end.format(DATE), risk.finishes.len());
            response.clone().on_hover_text_at_pointer(text);
        }
    }
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    painter.hline(rect.x_range(), floor, Stroke::new(1.0, line.color));
    let (font, colour) = (FontId::proportional(12.0), ui.visuals().text_color());
    let end = rect.left() + bars as f32 * wide;
    painter.text(pos2(rect.left(), rect.bottom()), Align2::LEFT_BOTTOM, first.format(DATE), font.clone(), colour);
    if end - rect.left() > 160.0 {
        painter.text(pos2(end, rect.bottom()), Align2::RIGHT_BOTTOM, last.format(DATE), font, colour);
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::app::tests::{click, menu, start};
    use crate::files::tests::TempDir;

    #[test]
    fn the_window_works_out_and_follows_changes() {
        let dir = TempDir::new("risk");
        let mut h = start(&dir);
        menu(&mut h, "Open example");
        h.state_mut().type_range(1, "4d to 9d").unwrap();
        assert_eq!(h.state().show_range(1), "4d to 9d");
        assert!(h.state_mut().type_range(1, "9d to 4d").is_err());
        assert!(h.state_mut().type_range(1, "long").is_err());
        click(&mut h, "Risk");
        for _ in 0..500 {
            h.step();
            if matches!(h.state().risk, Answer::Ready(_)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        h.run_steps(3);
        h.get_by_label("Watch these the most");
        let Answer::Ready(risk) = &h.state().risk else { panic!("never finished") };
        assert_eq!(risk.finishes.len(), TRIES);
        assert_eq!(risk.critical[4], 0, "the garden has lots of spare time");
        // An edit makes the answer out of date.
        h.state_mut().type_range(1, "").unwrap();
        assert!(matches!(h.state().risk, Answer::None));
        h.run_steps(3);
    }
}
