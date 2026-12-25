//! Printing: the list and chart drawn on pages of a PDF file.
//!
//! The pages are drawn with the same code as the screen, into shapes that are then
//! written to the PDF as real lines and letters, so they stay sharp at any size.

use std::sync::{Arc, Mutex};

use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    self, Align2, Color32, FallbackRequest, FontData, FontDefinitions, FontFamily, FontId, FontInsert,
    FontProvider, Pos2, Rect, Shape, pos2, vec2,
};
use krilla::Document;
use krilla::geom::{PathBuilder, Point};
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, FillRule, Stroke};
use krilla::surface::Surface;
use krilla::text::{Font, TextDirection};

use crate::app::App;
use crate::chart::Canvas;
use crate::list::{Col, HEADER, ROW};
use crate::text::DATE;

/// Points in a PDF for each unit on the screen, which makes the text about 10 points.
const SCALE: f32 = 0.75;
const MARGIN: f32 = 36.0;
const TITLE: f32 = 44.0;
const FOOTER: f32 = 24.0;

/// Paper lying on its side, in millimetres.
pub const PAPERS: [(&str, f32, f32); 5] = [
    ("A4", 297.0, 210.0),
    ("A3", 420.0, 297.0),
    ("A2", 594.0, 420.0),
    ("A1", 841.0, 594.0),
    ("A0", 1189.0, 841.0),
];

pub struct Pdf {
    pub bytes: Vec<u8>,
    pub pages: usize,
    /// How many columns did not fit.
    pub left_out: usize,
}

/// Finds system fonts for letters the built-in ones lack, and remembers which.
struct Finder {
    system: egui_system_font_provider::SystemFontProvider,
    found: Mutex<Vec<FontData>>,
}

impl FontProvider for Finder {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        let font = self.system.font_for(request)?;
        self.found.lock().ok()?.push(font.data.clone());
        Some(font)
    }
}

/// The fonts as the PDF needs them, in the order that the screen tries them.
struct Fonts(Vec<(FontData, Font)>);

impl Fonts {
    fn new(finder: &Finder) -> Self {
        let built_in = FontDefinitions::default();
        let names = built_in.families.get(&FontFamily::Proportional).into_iter().flatten();
        let fonts = names.filter_map(|n| built_in.font_data.get(n)).map(|d| FontData::clone(d));
        let found = finder.found.lock().map(|f| f.clone()).unwrap_or_default();
        let ready = |d: FontData| Some((d.clone(), Font::new(d.font.clone().into(), d.index)?));
        Fonts(fonts.chain(found).filter_map(ready).collect())
    }

    fn place_of(&self, c: char) -> Option<usize> {
        self.0.iter().position(|(d, _)| {
            let face = ttf_parser::Face::parse((*d.font).as_ref(), d.index);
            face.is_ok_and(|f| f.glyph_index(c).is_some())
        })
    }
}

fn opacity(c: Color32) -> NormalizedF32 {
    NormalizedF32::new(c.a() as f32 / 255.0).unwrap_or(NormalizedF32::ONE)
}
fn paint(c: Color32) -> krilla::paint::Paint {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    krilla::color::rgb::Color::new(r, g, b).into()
}
fn fill(c: Color32) -> Option<Fill> {
    (c.a() > 0).then(|| Fill { paint: paint(c), opacity: opacity(c), rule: FillRule::NonZero })
}
fn stroke(s: egui::Stroke) -> Option<Stroke> {
    let used = s.width > 0.0 && s.color.a() > 0;
    used.then(|| Stroke {
        paint: paint(s.color),
        opacity: opacity(s.color),
        width: s.width * SCALE,
        ..Default::default()
    })
}

struct Pen<'a, 'b> {
    surface: &'a mut Surface<'b>,
    fonts: &'a Fonts,
    /// Which font has each letter, as looking it up is slow.
    known: &'a mut std::collections::HashMap<char, Option<usize>>,
}

impl Pen<'_, '_> {
    fn path(&mut self, points: &[Pos2], closed: bool, inside: Color32, line: egui::Stroke) {
        let mut path = PathBuilder::new();
        for (i, p) in points.iter().enumerate() {
            if i == 0 {
                path.move_to(p.x * SCALE, p.y * SCALE);
            } else {
                path.line_to(p.x * SCALE, p.y * SCALE);
            }
        }
        if closed {
            path.close();
        }
        self.draw(path, if closed { fill(inside) } else { None }, stroke(line));
    }

    fn draw(&mut self, path: PathBuilder, fill: Option<Fill>, stroke: Option<Stroke>) {
        if let Some(path) = path.finish().filter(|_| fill.is_some() || stroke.is_some()) {
            self.surface.set_fill(fill);
            self.surface.set_stroke(stroke);
            self.surface.draw_path(&path);
        }
    }

    fn shape(&mut self, shape: &Shape) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|s| self.shape(s)),
            Shape::LineSegment { points, stroke } => {
                self.path(points, false, Color32::TRANSPARENT, *stroke);
            }
            Shape::Path(p) => {
                let colour = match p.stroke.color {
                    egui::epaint::ColorMode::Solid(c) => c,
                    _ => Color32::TRANSPARENT, // not used in the chart
                };
                self.path(&p.points, p.closed, p.fill, egui::Stroke::new(p.stroke.width, colour));
            }
            Shape::Rect(r) => {
                let corners = [
                    r.rect.left_top(),
                    r.rect.right_top(),
                    r.rect.right_bottom(),
                    r.rect.left_bottom(),
                ];
                self.path(&corners, true, r.fill, r.stroke);
            }
            Shape::Circle(c) => {
                let around = |i: i32| c.center + c.radius * egui::Vec2::angled(i as f32 * 0.2618);
                let points: Vec<Pos2> = (0..24).map(around).collect();
                self.path(&points, true, c.fill, c.stroke);
            }
            Shape::Text(t) => self.text(t),
            _ => {}
        }
    }

    fn text(&mut self, t: &egui::epaint::TextShape) {
        let Some(format) = t.galley.job.sections.first().map(|s| &s.format) else { return };
        let mut colour = t.override_text_color.unwrap_or(format.color);
        if colour == Color32::PLACEHOLDER {
            colour = t.fallback_color;
        }
        self.surface.set_fill(fill(colour));
        self.surface.set_stroke(None);
        for row in &t.galley.rows {
            // Letters next to each other that use the same font are drawn together.
            let mut runs: Vec<(usize, Pos2, String)> = vec![];
            for g in &row.glyphs {
                let fonts = self.fonts;
                let font = *self.known.entry(g.chr).or_insert_with(|| fonts.place_of(g.chr));
                match runs.last_mut() {
                    Some((last, _, text)) if g.chr == ' ' || font.is_none_or(|f| f == *last) => {
                        text.push(g.chr);
                    }
                    _ => runs.push((font.unwrap_or(0), g.pos, g.chr.into())),
                }
            }
            for (font, at, text) in runs {
                let Some((_, font)) = self.fonts.0.get(font) else { continue };
                let at = t.pos + row.pos.to_vec2() + at.to_vec2();
                let at = Point::from_xy(at.x * SCALE, at.y * SCALE);
                let size = format.font_id.size * SCALE;
                self.surface.draw_text(at, font.clone(), size, &text, false, TextDirection::Auto);
            }
        }
    }
}

/// Writes text that ends in "…" if it does not fit.
fn write(painter: &egui::Painter, at: Pos2, width: f32, text: String, strong: bool, colour: Color32) {
    let size = if strong { 13.5 } else { 13.0 };
    let format = TextFormat::simple(FontId::proportional(size), colour);
    let mut job = LayoutJob::single_section(text.replace('\n', " "), format);
    job.wrap = TextWrapping::truncate_at_width(width);
    let galley = painter.layout_job(job);
    painter.galley(at - vec2(0.0, galley.size().y / 2.0), galley, colour);
}

impl App {
    /// The columns that fit in the left part of the page, and how many do not.
    fn printed_columns(&self, room: f32) -> (Vec<Col>, usize) {
        let mut columns = self.columns();
        let all = columns.len();
        let mut used = 44.0;
        columns.retain(|c| {
            used += c.width();
            *c == Col::Name || used <= room
        });
        let left_out = all - columns.len();
        (columns, left_out)
    }

    /// The whole job, or what the filter shows of it.
    pub fn pdf(&mut self, (_, width, height): (&str, f32, f32)) -> Result<Pdf, String> {
        self.finish_edit();
        if self.rows.is_empty() {
            return Err("There is nothing to print yet".into());
        }
        let points = |mm: f32| mm / 25.4 * 72.0;
        let page = Rect::from_min_size(Pos2::ZERO, vec2(points(width), points(height)) / SCALE);
        let inside = page.shrink(MARGIN);
        let (columns, left_out) = self.printed_columns(inside.width() * 0.55);
        let list = 44.0 + columns.iter().map(|c| c.width()).sum::<f32>();
        let split = inside.left() + list + 6.0;
        let top = inside.top() + TITLE + HEADER;
        let rows = (((inside.bottom() - FOOTER - top) / ROW) as usize).max(1);
        let pages = self.rows.len().div_ceil(rows);

        let system = egui_system_font_provider::SystemFontProvider::new();
        let finder = Arc::new(Finder { system, found: Mutex::default() });
        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Light);
        ctx.add_font_provider(finder.clone());
        let input = || egui::RawInput { screen_rect: Some(page), ..Default::default() };
        ctx.run_ui(input(), |_| {}).drop_without_applying_deltas(); // gets the fonts ready

        let mut drawn = vec![];
        let selected = std::mem::replace(&mut self.cell.row, usize::MAX);
        let (left, scale) = self.whole_job(inside.right() - split);
        for number in 0..pages {
            let first = number * rows;
            let count = rows.min(self.rows.len() - first);
            let body = Rect::from_min_max(pos2(split, top), pos2(inside.right(), top + count as f32 * ROW));
            let canvas = Canvas { body, top: top - first as f32 * ROW, left, scale };
            let output = ctx.run_ui(input(), |ui| {
                self.draw_page_list(ui, inside, &columns, first, count, split);
                self.draw_chart(ui, &canvas);
                let page = format!("Page {} of {pages}", number + 1);
                let small = FontId::proportional(11.0);
                let grey = Color32::from_gray(90);
                ui.painter().text(inside.right_bottom(), Align2::RIGHT_BOTTOM, page, small.clone(), grey);
                let printed = chrono::Local::now().format("Printed %d/%m/%Y %H:%M from Open Project");
                ui.painter().text(inside.left_bottom(), Align2::LEFT_BOTTOM, printed, small, grey);
            });
            drawn.push(output.shapes.clone());
            output.drop_without_applying_deltas();
        }
        self.cell.row = selected;

        let fonts = Fonts::new(&finder);
        let mut known = Default::default();
        let mut document = Document::new();
        document.set_metadata(Metadata::new().title(self.project.name.clone()));
        for shapes in drawn {
            let size = PageSettings::from_wh(points(width), points(height)).ok_or("Bad paper size")?;
            let mut sheet = document.start_page_with(size);
            let mut surface = sheet.surface();
            for clipped in &shapes {
                let c = clipped.clip_rect.intersect(page);
                let mut clip = PathBuilder::new();
                let rect = krilla::geom::Rect::from_ltrb(
                    c.left() * SCALE,
                    c.top() * SCALE,
                    c.right() * SCALE,
                    c.bottom() * SCALE,
                );
                let Some(rect) = rect.filter(|_| c.is_positive()) else { continue };
                clip.push_rect(rect);
                let Some(clip) = clip.finish() else { continue };
                surface.push_clip_path(&clip, &FillRule::NonZero);
                Pen { surface: &mut surface, fonts: &fonts, known: &mut known }.shape(&clipped.shape);
                surface.pop();
            }
            surface.finish();
            sheet.finish();
        }
        let bytes = document.finish().map_err(|e| format!("The PDF could not be made: {e:?}"))?;
        Ok(Pdf { bytes, pages, left_out })
    }

    fn draw_page_list(
        &self,
        ui: &egui::Ui,
        inside: Rect,
        columns: &[Col],
        first: usize,
        count: usize,
        split: f32,
    ) {
        let painter = ui.painter();
        let (black, grey) = (Color32::BLACK, Color32::from_gray(110));
        let line = egui::Stroke::new(0.7, Color32::from_gray(190));
        let title = FontId::proportional(20.0);
        painter.text(inside.left_top(), Align2::LEFT_TOP, &self.project.name, title, black);
        if let Ok(s) = &self.result {
            let mut text = format!("Finishes {}", s.finish.format(DATE));
            if let Some(date) = self.project.progress_date {
                text = format!("Progress up to {}.  {text}", date.format(DATE));
            }
            painter.text(inside.right_top(), Align2::RIGHT_TOP, text, FontId::proportional(13.0), black);
        }

        let top = inside.top() + TITLE + HEADER;
        let bottom = top + count as f32 * ROW;
        painter.hline(inside.x_range(), top, line);
        let mut x = inside.left() + 44.0;
        for col in columns {
            let at = pos2(x + 4.0, top - HEADER / 2.0);
            write(painter, at, col.width() - 8.0, col.title(&self.project), true, black);
            painter.vline(x, top - HEADER..=bottom, line);
            x += col.width();
        }
        painter.vline(split - 1.0, top - HEADER..=bottom, line);
        for i in 0..count {
            let (row, y) = (first + i, top + (i as f32 + 0.5) * ROW);
            painter.hline(inside.left()..=split, y + ROW / 2.0, line);
            if let Some(task) = self.task_on(row) {
                write(painter, pos2(inside.left() + 4.0, y), 36.0, (task + 1).to_string(), false, grey);
            }
            let mut x = inside.left() + 44.0;
            for col in columns {
                let indent = if *col == Col::Name { self.rows[row].depth as f32 * 14.0 } else { 0.0 };
                let strong = self.task_on(row).is_none();
                let width = (col.width() - 8.0 - indent).max(10.0);
                write(painter, pos2(x + 4.0 + indent, y), width, self.cell_text(row, *col), strong, black);
                x += col.width();
            }
        }
    }
}

/// Opens a file with the program the computer uses for it.
pub fn open_with_system(path: &std::path::Path) -> std::io::Result<()> {
    let program = match std::env::consts::OS {
        "windows" => "explorer",
        "macos" => "open",
        _ => "xdg-open",
    };
    let mut child = std::process::Command::new(program).arg(path).spawn()?;
    std::thread::spawn(move || child.wait()); // so that nothing is left behind when it ends
    Ok(())
}
