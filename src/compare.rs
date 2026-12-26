//! A two-pane, still-image comparison. Zoom is relative to each image's fit
//! scale, and pan is normalized to rendered image dimensions so linked images
//! remain in comparable positions even when their aspect ratios differ.
use crate::library::{self, MediaKind, ThemeChoice};
use crate::{media, theme};
use egui::{Align2, ColorImage, Context, FontId, Pos2, Rect, Sense, TextureHandle, TextureOptions, Ui, Vec2, vec2};
use image::RgbaImage;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompareView {
    zoom: f32,
    pan: Vec2,
}

impl Default for CompareView {
    fn default() -> Self { Self { zoom: 1.0, pan: Vec2::ZERO } }
}

impl CompareView {
    fn image_size(self, dimensions: Vec2, canvas: Rect) -> Vec2 {
        let fit = (canvas.width() / dimensions.x.max(1.0)).min(canvas.height() / dimensions.y.max(1.0)).min(1.0).max(0.0001);
        dimensions * fit * self.zoom
    }

    fn pan_by(&mut self, delta: Vec2, dimensions: Vec2, canvas: Rect) {
        let size = self.image_size(dimensions, canvas);
        self.pan += vec2(delta.x / size.x.max(1.0), delta.y / size.y.max(1.0));
        self.pan = self.pan.clamp(Vec2::splat(-1.5), Vec2::splat(1.5));
    }

    fn zoom_at(&mut self, factor: f32, point: Pos2, dimensions: Vec2, canvas: Rect) {
        if !factor.is_finite() || factor <= 0.0 { return; }
        let old = self.image_size(dimensions, canvas);
        self.zoom = (self.zoom * factor).clamp(0.1, 64.0);
        let new = self.image_size(dimensions, canvas);
        let offset = point - canvas.center();
        self.pan += vec2(
            offset.x / new.x.max(1.0) - offset.x / old.x.max(1.0),
            offset.y / new.y.max(1.0) - offset.y / old.y.max(1.0),
        );
        self.pan = self.pan.clamp(Vec2::splat(-1.5), Vec2::splat(1.5));
    }
}

struct Pane {
    path: PathBuf,
    texture: Option<TextureHandle>,
    dimensions: Vec2,
    error: Option<String>,
}

impl Pane {
    fn new(path: PathBuf) -> Self {
        Self { path, texture: None, dimensions: vec2(1.0, 1.0), error: None }
    }
}

pub struct Comparison {
    panes: [Pane; 2],
    views: [CompareView; 2],
    linked: bool,
    active: usize,
    results: mpsc::Receiver<(usize, Result<RgbaImage, String>)>,
}

impl Comparison {
    pub fn new(paths: [PathBuf; 2], ctx: &Context) -> Self {
        let results = Self::start_load(paths.clone(), ctx.clone());
        Self { panes: paths.map(Pane::new), views: [CompareView::default(); 2], linked: true, active: 0, results }
    }

    fn start_load(paths: [PathBuf; 2], ctx: Context) -> mpsc::Receiver<(usize, Result<RgbaImage, String>)> {
        let (sender, receiver) = mpsc::channel();
        // Decode off the UI thread; drop CPU buffers immediately after upload.
        let fallback = sender.clone();
        if let Err(error) = std::thread::Builder::new().name("duck-compare-loader".into()).spawn(move || {
            for (index, path) in paths.into_iter().enumerate() {
                if sender.send((index, media::load_compare_still(&path))).is_err() { break; }
                ctx.request_repaint();
            }
        }) {
            for index in 0..2 { let _ = fallback.send((index, Err(format!("Could not start comparison: {error}")))); }
        }
        receiver
    }

    pub fn contains_path(&self, path: &Path) -> bool {
        self.panes.iter().any(|pane| pane.path == path)
    }

    pub fn reload(&mut self, ctx: &Context) {
        let paths = [self.panes[0].path.clone(), self.panes[1].path.clone()];
        self.results = Self::start_load(paths.clone(), ctx.clone());
        self.panes = paths.map(Pane::new);
    }

    pub fn poll(&mut self, ctx: &Context) {
        for (index, result) in self.results.try_iter() {
            let pane = &mut self.panes[index];
            match result {
                Ok(pixels) => {
                    let size = [pixels.width() as usize, pixels.height() as usize];
                    pane.dimensions = vec2(size[0] as f32, size[1] as f32);
                    let max_side = ctx.input(|input| input.max_texture_side);
                    if size.into_iter().any(|side| side > max_side) {
                        pane.error = Some(format!("Image exceeds the graphics device's {max_side}px texture limit."));
                    } else {
                        pane.texture = Some(ctx.load_texture(
                            format!("duck-compare-{index}"), ColorImage::from_rgba_unmultiplied(size, pixels.as_raw()), TextureOptions::LINEAR
                        ));
                    }
                }
                Err(error) => pane.error = Some(error),
            }
        }
    }

    fn sync_active(&mut self) {
        if self.linked { self.views[1 - self.active] = self.views[self.active]; }
    }

    pub fn reset(&mut self) { self.views = [CompareView::default(); 2]; }

    fn toggle_link(&mut self) {
        self.linked = !self.linked;
        self.sync_active();
    }

    pub fn step_zoom(&mut self, factor: f32) {
        self.views[self.active].zoom = (self.views[self.active].zoom * factor).clamp(0.1, 64.0);
        self.sync_active();
    }

    pub fn draw(&mut self, ui: &mut Ui, theme: ThemeChoice, input_enabled: bool) -> bool {
        let mut back = false;
        ui.horizontal_wrapped(|ui| {
            if theme::secondary_button(ui, "Back to gallery (Esc)").clicked() { back = true; }
            ui.label(egui::RichText::new("Compare images").size(19.0).strong().color(theme::text_color(theme)));
            let label = if self.linked { "Linked pan & zoom" } else { "Link pan & zoom" };
            if theme::checkbox(ui, label, self.linked, 176.0).clicked() { self.toggle_link(); }
            if theme::secondary_button(ui, "Fit both (0)").clicked() { self.reset(); }
            if theme::secondary_button(ui, "?").clicked() { self.step_zoom(1.0 / 1.2); }
            if theme::secondary_button(ui, "+").clicked() { self.step_zoom(1.2); }
        });
        ui.label(egui::RichText::new("Drag to pan ? Scroll to zoom ? Double-click to fit ? Click a pane to make it active").size(12.0).color(theme::muted_text(theme)));
        ui.add_space(6.0);
        let height = ui.available_height().max(90.0);
        ui.columns(2, |columns| {
            // First collect both input responses, then paint from the final shared
            // view so the left/right images move together in the same frame.
            let mut canvases = [Rect::NOTHING; 2];
            for (index, col) in columns.iter_mut().enumerate() {
                let name = self.panes[index].path.file_name().and_then(|name| name.to_str()).unwrap_or("Image");
                col.horizontal(|ui| {
                    let side = if index == 0 { "A" } else { "B" };
                    ui.label(egui::RichText::new(side).strong().color(theme::accent_color(theme)));
                    ui.add(egui::Label::new(name).truncate()).on_hover_text(self.panes[index].path.display().to_string());
                });
                let (rect, response) = col.allocate_exact_size(vec2(col.available_width(), (height - 26.0).max(40.0)), Sense::click_and_drag());
                let canvas = rect.shrink(2.0);
                canvases[index] = canvas;
                if input_enabled && (response.clicked() || response.drag_started() || response.double_clicked()) {
                    self.active = index;
                }
                if input_enabled && self.panes[index].texture.is_some() {
                    let dims = self.panes[index].dimensions;
                    if response.dragged() {
                        self.active = index;
                        self.views[index].pan_by(response.drag_delta(), dims, canvas);
                        self.sync_active();
                    }
                    if response.double_clicked() {
                        self.active = index;
                        self.views[index] = CompareView::default();
                        self.sync_active();
                    }
                    if response.hovered() {
                        let (scroll, zoom, pointer) = col.input(|input| (input.raw_scroll_delta.y, input.zoom_delta(), input.pointer.hover_pos()));
                        if let Some(pointer) = pointer {
                            let factor = (scroll * 0.0022).exp() * zoom;
                            if (factor - 1.0).abs() > 0.001 {
                                self.active = index;
                                self.views[index].zoom_at(factor, pointer, dims, canvas);
                                self.sync_active();
                            }
                        }
                    }
                }
            }
            for (index, col) in columns.iter_mut().enumerate() {
                let canvas = canvases[index];
                let painter = col.painter().with_clip_rect(canvas);
                painter.rect_filled(canvas, 3.0, theme::background_color(theme));
                let pane = &self.panes[index];
                let view = self.views[index];
                if let Some(texture) = &pane.texture {
                    let size = view.image_size(pane.dimensions, canvas);
                    let center = canvas.center() + vec2(view.pan.x * size.x, view.pan.y * size.y);
                    painter.image(texture.id(), Rect::from_center_size(center, size), Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                    let scale = size.x / pane.dimensions.x * 100.0;
                    let label = format!("{} ? {}  ?  {:.0}%", pane.dimensions.x as u32, pane.dimensions.y as u32, scale);
                    let rect = Rect::from_min_size(canvas.left_bottom() - vec2(-8.0, 29.0), vec2(175.0, 22.0));
                    painter.rect_filled(rect, 4.0, theme::chrome_color(theme).gamma_multiply(0.95));
                    painter.text(rect.center(), Align2::CENTER_CENTER, label, FontId::proportional(12.0), theme::text_color(theme));
                } else if let Some(error) = &pane.error {
                    let galley = painter.layout(error.clone(), FontId::proportional(14.0), theme::error_text(theme), (canvas.width() - 24.0).max(50.0));
                    painter.galley(canvas.center() - galley.size() * 0.5, galley, theme::error_text(theme));
                } else {
                    egui::Spinner::new().size(26.0).paint_at(col, Rect::from_center_size(canvas.center(), vec2(26.0, 26.0)));
                }
                col.painter().rect_stroke(canvas, 3.0, egui::Stroke::new(if self.active == index { 2.0_f32 } else { 1.0_f32 }, if self.active == index { theme::accent_color(theme) } else { theme::border_color(theme) }), egui::StrokeKind::Inside);
            }
        });
        back
    }
}

pub fn supports_path(path: &Path) -> bool {
    library::classify(path) == Some(MediaKind::Image)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linked_normalized_coordinates_and_fit_relative_zoom() {
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let dims = vec2(800.0, 600.0);
        let mut view = CompareView::default();
        view.pan_by(vec2(40.0, 30.0), dims, canvas);
        assert_eq!(view.pan, vec2(0.1, 0.1));
        view.zoom_at(2.0, canvas.center(), dims, canvas);
        assert_eq!(view.zoom, 2.0);
        assert_eq!(view.pan, vec2(0.1, 0.1));
        assert_eq!(view.image_size(dims, canvas), vec2(800.0, 600.0));
        assert_eq!(view.image_size(vec2(400.0, 800.0), canvas), vec2(300.0, 600.0));
    }

    #[test]
    fn zoom_preserves_pointer_anchor() {
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let dims = vec2(800.0, 600.0);
        let point = canvas.center() + vec2(100.0, 0.0);
        let mut view = CompareView::default();
        view.zoom_at(2.0, point, dims, canvas);
        assert_eq!(view.pan, vec2(-0.125, 0.0));
    }
}
