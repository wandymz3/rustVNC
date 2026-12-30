//! Colores, letras, iconos y controles comunes.
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontFamily, FontId, RichText, Sense, Stroke, Vec2,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const ACCENT: Color32 = Color32::from_rgb(232, 115, 58);
/// Fondo de lo elegido: el acento, apagado.
pub const TINT: Color32 = Color32::from_rgb(67, 43, 34);
pub const BG: Color32 = Color32::from_rgb(18, 20, 25);
pub const PANEL: Color32 = Color32::from_rgb(26, 29, 36);
pub const CARD: Color32 = Color32::from_rgb(34, 38, 47);
pub const HOVER: Color32 = Color32::from_rgb(46, 51, 62);
pub const BORDER: Color32 = Color32::from_rgb(49, 54, 66);
pub const TEXT: Color32 = Color32::from_rgb(228, 231, 237);
pub const MUTED: Color32 = Color32::from_rgb(148, 156, 171);
pub const GREEN: Color32 = Color32::from_rgb(82, 200, 126);
pub const AMBER: Color32 = Color32::from_rgb(242, 181, 74);
pub const RED: Color32 = Color32::from_rgb(240, 104, 94);

/// Phosphor Icons (licencia MIT, en `assets/fonts`).
pub mod ico {
    pub const HOME: &str = "\u{e2c2}";
    pub const PLUS: &str = "\u{e3d4}";
    pub const MONITOR: &str = "\u{e32e}";
    pub const EXPAND: &str = "\u{e1d0}";
    pub const SHRINK: &str = "\u{e1ce}";
    pub const FIT: &str = "\u{e626}";
    pub const FOLDER: &str = "\u{e24a}";
    pub const FOLDER_OPEN: &str = "\u{e256}";
    pub const FILE: &str = "\u{e230}";
    pub const ZOOM_IN: &str = "\u{e310}";
    pub const ZOOM_OUT: &str = "\u{e30e}";
    pub const KEYBOARD: &str = "\u{e2d8}";
    pub const LOCK: &str = "\u{e2fe}";
    pub const GEAR: &str = "\u{e272}";
    pub const CLOSE: &str = "\u{e4f6}";
    pub const MORE: &str = "\u{e1fe}";
    pub const DOWNLOAD: &str = "\u{e20c}";
    pub const UPLOAD: &str = "\u{e4c0}";
    pub const UP: &str = "\u{e08e}";
    pub const REFRESH: &str = "\u{e036}";
    pub const TRASH: &str = "\u{e4a6}";
    pub const RENAME: &str = "\u{e3b4}";
    pub const CUT: &str = "\u{eae0}";
    pub const COPY: &str = "\u{e1ca}";
    pub const PASTE: &str = "\u{e196}";
    pub const NEW_FOLDER: &str = "\u{e258}";
    pub const WARNING: &str = "\u{e4e2}";
    pub const DONE: &str = "\u{e184}";
    pub const CROP: &str = "\u{e1d4}";
    pub const DRIVE: &str = "\u{e2a0}";
    pub const SEARCH: &str = "\u{e30c}";
    pub const CAMERA: &str = "\u{e10e}";
    pub const RECORD: &str = "\u{e3ee}";
    pub const OPEN: &str = "\u{e136}";
    pub const CLOSED: &str = "\u{e13a}";
    pub const POWER: &str = "\u{e3da}";
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("iconos".into()))
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("negrita".into()))
}
pub fn icon(i: &str, size: f32) -> RichText {
    RichText::new(i).font(icon_font(size))
}

pub fn install(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    let mut add = |name: &str, d: FontData| {
        f.font_data.insert(name.into(), Arc::new(d));
    };
    add("inter", FontData::from_static(include_bytes!("../../assets/fonts/Inter-Regular.otf")));
    add("inter-b", FontData::from_static(include_bytes!("../../assets/fonts/Inter-SemiBold.otf")));
    add("iconos", FontData::from_static(include_bytes!("../../assets/fonts/iconos.ttf")));
    // Para nombres de archivo en otros alfabetos.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut others = vec!["iconos".to_owned()];
    #[cfg(windows)]
    if let Some(win) = std::env::var_os("WINDIR") {
        for name in ["segoeui.ttf", "msyh.ttc"] {
            if let Ok(b) = std::fs::read(std::path::Path::new(&win).join("Fonts").join(name)) {
                add(name, FontData::from_owned(b));
                others.push(name.to_owned());
            }
        }
    }
    let base = f.families[&FontFamily::Proportional].clone();
    let family = |first: &str| [&[first.to_owned()][..], &base, &others].concat();
    f.families.insert(FontFamily::Proportional, family("inter"));
    f.families.insert(FontFamily::Name("negrita".into()), family("inter-b"));
    f.families.insert(FontFamily::Name("iconos".into()), vec!["iconos".into(), "inter".into()]);
    ctx.set_fonts(f);

    ctx.set_theme(egui::Theme::Dark);
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
    ctx.all_styles_mut(|s| {
        use egui::TextStyle::*;
        s.text_styles = [
            (Small, FontId::proportional(11.5)),
            (Body, FontId::proportional(14.0)),
            (Button, FontId::proportional(14.0)),
            (Heading, bold(19.0)),
            (Monospace, FontId::monospace(13.0)),
        ]
        .into();
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(10);
        v.extreme_bg_color = Color32::from_rgb(13, 15, 19);
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.hyperlink_color = ACCENT;
        let w = &mut v.widgets;
        for (st, fill, line) in [
            (&mut w.noninteractive, PANEL, BORDER),
            (&mut w.inactive, CARD, BORDER),
            (&mut w.hovered, HOVER, Color32::from_rgb(72, 79, 95)),
            (&mut w.active, HOVER, ACCENT),
            (&mut w.open, HOVER, BORDER),
        ] {
            st.bg_fill = fill;
            st.weak_bg_fill = fill;
            st.bg_stroke = Stroke::new(1.0, line);
            st.fg_stroke = Stroke::new(1.0, TEXT);
            st.corner_radius = CornerRadius::same(8);
            st.expansion = 0.0;
        }
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.item_spacing = Vec2::splat(8.0);
        s.spacing.menu_margin = egui::Margin::same(8);
        s.spacing.interact_size.y = 30.0;
        s.spacing.tooltip_width = 280.0;
    });
}

pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE).font(bold(14.0)))
        .fill(ACCENT)
        .stroke(Stroke::NONE)
}

/// Botón cuadrado con un icono y su explicación al pasar el ratón.
pub fn tool(ui: &mut egui::Ui, i: &str, hint: &str, on: bool) -> egui::Response {
    tool_sized(ui, i, hint, on, Vec2::splat(32.0))
}

pub fn tool_sized(ui: &mut egui::Ui, i: &str, hint: &str, on: bool, size: Vec2) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, hint));
    let hot = enabled && (r.hovered() || r.has_focus());
    if on || hot {
        ui.painter().rect_filled(rect, 8.0, if on { TINT } else { HOVER });
    }
    let color = match (on, hot, enabled) {
        (_, _, false) => BORDER,
        (true, ..) => ACCENT,
        (_, true, _) => Color32::WHITE,
        _ => Color32::from_rgb(190, 197, 209),
    };
    let font = icon_font((size.y * 0.6).round());
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, i, font, color);
    r.on_hover_text(hint).on_disabled_hover_text(hint)
}

/// Menú que cuelga de un botón. Devuelve si está abierto.
pub fn menu(r: &egui::Response, keep_open: bool, add: impl FnOnce(&mut egui::Ui)) -> bool {
    use egui::PopupCloseBehavior::*;
    egui::Popup::menu(r)
        .close_behavior(if keep_open { CloseOnClickOutside } else { CloseOnClick })
        .show(|ui| {
            ui.set_width(250.0);
            add(ui);
        })
        .is_some()
}

/// Menú del botón derecho de un campo de texto. `secret`: no deja copiarlo.
pub fn text_menu(r: &egui::Response, secret: bool) {
    use egui::ViewportCommand::{RequestCopy, RequestCut, RequestPaste};
    r.context_menu(|ui| {
        ui.set_width(150.0);
        let mut option = |i, text, command| {
            if item(ui, i, text).clicked() {
                r.request_focus();
                ui.ctx().send_viewport_cmd(command);
                ui.close();
            }
        };
        option(ico::PASTE, "Pegar", RequestPaste);
        if !secret {
            option(ico::COPY, "Copiar", RequestCopy);
            option(ico::CUT, "Cortar", RequestCut);
        }
    });
}

/// Entrada de menú con icono, a todo el ancho.
pub fn item(ui: &mut egui::Ui, i: &str, text: &str) -> egui::Response {
    entry(ui, i, text, false)
}

pub fn entry(ui: &mut egui::Ui, i: &str, text: &str, on: bool) -> egui::Response {
    let font = FontId::proportional(14.0);
    let g = ui.painter().layout_no_wrap(text.into(), font, Color32::PLACEHOLDER);
    let width = (g.size().x + 46.0).max(ui.available_width());
    let (rect, r) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    let enabled = ui.is_enabled();
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, text));
    if enabled && (r.hovered() || r.has_focus()) {
        ui.painter().rect_filled(rect, 6.0, HOVER);
    }
    let color = match (enabled, on) {
        (false, _) => BORDER,
        (_, true) => ACCENT,
        _ => TEXT,
    };
    let mid = rect.left_center();
    let p = ui.painter();
    p.text(mid + Vec2::new(17.0, 0.0), egui::Align2::CENTER_CENTER, i, icon_font(17.0), color);
    p.galley(egui::pos2(mid.x + 34.0, mid.y - g.size().y / 2.0), g, color);
    r
}

pub fn modal(id: &'static str) -> egui::Modal {
    let frame = egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(16)
        .inner_margin(22);
    egui::Modal::new(egui::Id::unique(id)).frame(frame)
}

pub fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(text).size(12.0).color(MUTED));
}

pub fn separator(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(9.0, 20.0), Sense::hover());
    ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, BORDER));
}

/// Corta por el final lo que no quepa en `width`.
pub fn line(p: &egui::Painter, text: &str, font: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(10.0));
    p.layout_job(job)
}

/// Avisos breves abajo a la derecha.
#[derive(Default)]
pub struct Toasts(Vec<(Instant, bool, String)>);

impl Toasts {
    pub fn info(&mut self, t: impl Into<String>) {
        self.add(false, t.into());
    }
    pub fn error(&mut self, t: impl Into<String>) {
        self.add(true, t.into());
    }
    fn add(&mut self, bad: bool, t: String) {
        self.0.retain(|o| o.2 != t);
        self.0.push((Instant::now(), bad, t));
        let extra = self.0.len().saturating_sub(4);
        self.0.drain(..extra);
    }

    pub fn show(&mut self, ctx: &egui::Context, corner: egui::Pos2) {
        let life = |bad: bool| Duration::from_secs(if bad { 10 } else { 5 });
        self.0.retain(|t| t.0.elapsed() < life(t.1));
        if self.0.is_empty() {
            return;
        }
        let mut gone = None;
        egui::Area::new(egui::Id::unique("avisos"))
            .order(egui::Order::Tooltip)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(corner)
            .show(ctx, |ui| {
                for (n, (_, bad, text)) in self.0.iter().enumerate() {
                    let frame = egui::Frame::new()
                        .fill(CARD)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(10)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_width(300.0);
                            ui.horizontal_top(|ui| {
                                let (i, c) = if *bad { (ico::WARNING, RED) } else { (ico::DONE, GREEN) };
                                ui.label(icon(i, 18.0).color(c));
                                ui.add(egui::Label::new(text).wrap().selectable(false));
                            });
                        });
                    if frame.response.interact(Sense::click()).clicked() {
                        gone = Some(n);
                    }
                }
            });
        if let Some(n) = gone {
            self.0.remove(n);
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}
