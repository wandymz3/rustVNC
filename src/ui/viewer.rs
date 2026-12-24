//! Una sesión en pantalla: imagen, ratón, barra de herramientas y avisos.
use super::{ACCENT, CARD, MUTED, primary};
use crate::input::sym;
use crate::rfb::Rect as Area;
use crate::rfb::conn::Out;
use crate::session::{Session, State};
use crate::store::{CAN_SAVE_PASSWORDS, Connection, Quality, Store, protect};
use eframe::egui::{self, Color32, ColorImage, Pos2, RichText, Sense, TextureOptions, Vec2};
use std::path::Path;
use std::time::{Duration, Instant};

pub struct Tab {
    pub conn: Connection,
    pub session: Session,
    tex: Option<egui::TextureHandle>,
    tex_generation: u64,
    cursor: Option<(egui::TextureHandle, Vec2)>,
    cursor_generation: u64,
    buttons: u8,
    pos: (u16, u16),
    wheel: Vec2,
    password: String,
    remember: bool,
    /// Contraseña enviada, a la espera de saber si es buena para guardarla.
    to_save: Option<String>,
    focus_password: bool,
    popup_open: bool,
}

#[derive(Default)]
pub struct Response {
    pub changed: bool,
    pub toggle_fullscreen: bool,
    pub close: bool,
}

const UV: egui::Rect = egui::Rect { min: Pos2::new(0.0, 0.0), max: Pos2::new(1.0, 1.0) };
const GREEN: Color32 = Color32::from_rgb(90, 200, 120);
const AMBER: Color32 = Color32::from_rgb(240, 180, 70);
const RED: Color32 = Color32::from_rgb(235, 95, 85);

impl Tab {
    pub fn new(conn: Connection, session: Session) -> Self {
        Self {
            conn,
            session,
            tex: None,
            tex_generation: 0,
            cursor: None,
            cursor_generation: 0,
            buttons: 0,
            pos: (0, 0),
            wheel: Vec2::ZERO,
            password: String::new(),
            remember: CAN_SAVE_PASSWORDS,
            to_save: None,
            focus_password: true,
            popup_open: false,
        }
    }

    pub fn color(&self) -> Color32 {
        match self.session.state() {
            State::Connected { .. } => GREEN,
            State::Down { .. } | State::Closed => RED,
            _ => AMBER,
        }
    }

    pub fn takes_input(&self) -> bool {
        !self.conn.view_only && !self.popup_open && self.session.is_connected()
    }

    pub fn key(&self, down: bool, sym: u32) {
        if !self.conn.view_only {
            self.session.send(Out::Key { down, sym });
        }
    }

    fn chord(&self, keys: &[u32]) {
        keys.iter().for_each(|&s| self.key(true, s));
        keys.iter().rev().for_each(|&s| self.key(false, s));
    }

    pub fn release_buttons(&mut self) {
        if std::mem::take(&mut self.buttons) != 0 {
            self.pointer(0);
        }
    }

    fn pointer(&self, buttons: u8) {
        let (x, y) = self.pos;
        self.session.send(Out::Pointer { x, y, buttons });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, fullscreen: bool) -> Response {
        let mut out = Response::default();
        if !fullscreen {
            egui::Panel::top("herramientas")
                .frame(egui::Frame::new().fill(CARD).inner_margin(egui::Margin::symmetric(8, 5)))
                .show_separator_line(false)
                .show(ui, |ui| self.toolbar(ui, false, &mut out));
        }
        self.upload(ui.ctx());
        let area = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::from_rgb(12, 13, 16)))
            .show(ui, |ui| {
                self.screen(ui);
                ui.max_rect()
            })
            .inner;
        if fullscreen {
            self.floating_bar(ui.ctx(), &mut out);
        }
        self.overlay(ui.ctx(), area, &mut out);
        out
    }

    fn floating_bar(&mut self, ctx: &egui::Context, out: &mut Response) {
        let id = egui::Id::unique("barra-flotante");
        let screen = ctx.content_rect();
        let open: bool = ctx.data(|d| d.get_temp(id)).unwrap_or(false);
        let mouse = ctx.input(|i| i.pointer.latest_pos());
        let wanted = match mouse {
            Some(p) if open => p.y < screen.min.y + 60.0,
            // Zona estrecha y centrada, para no estorbar al usar el borde remoto.
            Some(p) => p.y <= screen.min.y + 1.0 && (p.x - screen.center().x).abs() < 200.0,
            None => false,
        };
        let show = (wanted && self.buttons == 0) || self.popup_open;
        ctx.data_mut(|d| d.insert_temp(id, show));
        if show {
            egui::Area::new(id)
                .anchor(egui::Align2::CENTER_TOP, Vec2::ZERO)
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    egui::Frame::new().fill(CARD).corner_radius(8).inner_margin(8).show(ui, |ui| {
                        self.toolbar(ui, true, out);
                    });
                });
        } else if mouse.is_none() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, fullscreen: bool, out: &mut Response) {
        let mut popup = false;
        ui.horizontal(|ui| {
            let live = self.session.is_connected();
            let fs = if fullscreen { "Salir de pantalla completa" } else { "Pantalla completa" };
            if ui.button(fs).on_hover_text("Ctrl+Alt+Mayús+F").clicked() {
                out.toggle_fullscreen = true;
            }
            let fit = if self.conn.fit { "Tamaño real" } else { "Ajustar a la ventana" };
            if ui.button(fit).clicked() {
                self.conn.fit = !self.conn.fit;
                out.changed = true;
            }
            let keys = ui.add_enabled_ui(live && !self.conn.view_only, |ui| {
                ui.menu_button("Enviar teclas", |ui| {
                    let (c, a) = (sym::CTRL_L, sym::ALT_L);
                    for (name, k) in [
                        ("Ctrl+Alt+Supr", &[c, a, sym::DELETE][..]),
                        ("Ctrl+Mayús+Esc", &[c, sym::SHIFT_L, sym::ESCAPE]),
                        ("Alt+Tab", &[a, sym::TAB]),
                        ("Alt+F4", &[a, sym::F1 + 3]),
                        ("Tecla Windows", &[sym::SUPER_L]),
                    ] {
                        if ui.button(name).clicked() {
                            self.chord(k);
                            ui.close();
                        }
                    }
                })
                .inner
                .is_some()
            });
            popup |= keys.inner;
            let menu = egui::containers::menu::MenuButton::new("Opciones").config(
                egui::containers::menu::MenuConfig::new()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
            );
            let (_, inner) = menu.ui(ui, |ui| {
                let c = &mut self.conn;
                let mut view = false;
                if ui.checkbox(&mut c.auto_reconnect, "Reconectar automáticamente").changed() {
                    self.session.set_auto_reconnect(c.auto_reconnect);
                    out.changed = true;
                }
                view |= ui.checkbox(&mut c.view_only, "Solo ver, sin controlar").changed();
                out.changed |= ui.checkbox(&mut c.clipboard, "Compartir el portapapeles").changed();
                if cfg!(windows) {
                    out.changed |= ui
                        .checkbox(&mut c.grab_keys, "Enviar la tecla Windows y Alt+Tab al remoto")
                        .changed();
                }
                ui.separator();
                ui.label(RichText::new("Calidad de imagen").color(MUTED));
                for q in Quality::ALL {
                    view |= ui.radio_value(&mut c.quality, q, q.label()).changed();
                }
                if view {
                    self.session.set_view(c.quality.jpeg(), c.view_only);
                    out.changed = true;
                }
            });
            popup |= inner.is_some();
            if fullscreen {
                if ui.button("Desconectar").clicked() {
                    out.close = true;
                }
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (w, h) = {
                    let f = self.session.framebuffer().lock().unwrap();
                    (f.w, f.h)
                };
                let name = self.session.remote_name();
                if live {
                    let t = RichText::new(format!("{name}  {w}×{h}")).color(MUTED);
                    ui.add(egui::Label::new(t).truncate());
                }
            });
        });
        self.popup_open = popup;
    }

    fn upload(&mut self, ctx: &egui::Context) {
        let mut fb = self.session.framebuffer().lock().unwrap();
        let image = |a: Area, px: &[u8]| ColorImage::from_rgba_premultiplied([a.w, a.h], px);
        let dirty = fb.take_dirty();
        if fb.w > 0 && fb.h > 0 {
            if fb.generation != self.tex_generation || self.tex.is_none() {
                let max = ctx.input(|i| i.max_texture_side);
                if fb.w <= max && fb.h <= max {
                    let img = image(Area { x: 0, y: 0, w: fb.w, h: fb.h }, &fb.data);
                    self.tex = Some(ctx.load_texture("pantalla", img, TextureOptions::LINEAR));
                } else {
                    self.tex = None;
                }
                self.tex_generation = fb.generation;
            } else if let Some(t) = &mut self.tex {
                for a in dirty {
                    t.set_partial([a.x, a.y], image(a, &fb.region(a)), TextureOptions::LINEAR);
                }
            }
        }
        if fb.cursor_generation != self.cursor_generation {
            self.cursor_generation = fb.cursor_generation;
            self.cursor = fb.cursor.as_ref().filter(|c| c.w > 0 && c.h > 0).map(|c| {
                let img = ColorImage::from_rgba_unmultiplied([c.w, c.h], &c.rgba);
                let t = ctx.load_texture("cursor", img, TextureOptions::LINEAR);
                (t, Vec2::new(c.hot_x as f32, c.hot_y as f32))
            });
        }
    }

    fn screen(&mut self, ui: &mut egui::Ui) {
        let Some(tex) = &self.tex else { return };
        let (id, px) = (tex.id(), tex.resolution_vec2());
        let avail = ui.available_size();
        let one = 1.0 / ui.ctx().pixels_per_point();
        if self.conn.fit {
            let k = (avail.x / px.x).min(avail.y / px.y);
            // A tamaño casi real, el píxel exacto se ve mejor que el escalado.
            let k = if (k / one - 1.0).abs() < 0.01 { one } else { k };
            let r = egui::Rect::from_center_size(ui.max_rect().center(), px * k);
            self.canvas(ui, r, id, k);
        } else {
            egui::ScrollArea::both()
                .auto_shrink(false)
                .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR)
                .show(ui, |ui| {
                    let size = px * one;
                    let (r, _) = ui.allocate_exact_size(size.max(avail), Sense::hover());
                    self.canvas(ui, egui::Rect::from_center_size(r.center(), size), id, one);
                });
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui, r: egui::Rect, tex: egui::TextureId, k: f32) {
        let ppp = ui.ctx().pixels_per_point();
        let r = egui::Rect::from_min_size(
            Pos2::new((r.min.x * ppp).round() / ppp, (r.min.y * ppp).round() / ppp),
            r.size(),
        );
        ui.painter().image(tex, r, UV, Color32::WHITE);
        let resp = ui.interact(r, ui.scope_id().with("lienzo"), Sense::click_and_drag());
        if !self.takes_input() {
            self.buttons = 0;
            return;
        }
        let over = resp.contains_pointer();
        self.mouse(ui, r, k, over);
        if over
            && let Some(p) = ui.input(|i| i.pointer.latest_pos())
            && let Some((t, hot)) = &self.cursor
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
            // Nunca más pequeño que a tamaño real, para no perderlo de vista.
            let s = k.max(1.0 / ppp);
            let at = egui::Rect::from_min_size(p - *hot * s, t.resolution_vec2() * s);
            ui.painter().image(t.id(), at, UV, Color32::WHITE);
        }
    }

    fn mouse(&mut self, ui: &egui::Ui, r: egui::Rect, k: f32, over: bool) {
        let (w, h) = (r.width() / k, r.height() / k);
        let to_remote = |p: Pos2| {
            let v = (p - r.min) / k;
            (v.x.clamp(0.0, w - 1.0) as u16, v.y.clamp(0.0, h - 1.0) as u16)
        };
        // Uno a uno y en orden: un doble clic rápido cabe en un fotograma.
        for e in ui.input(|i| i.events.clone()) {
            match e {
                egui::Event::PointerMoved(p) if over || self.buttons != 0 => {
                    self.pos = to_remote(p);
                    self.pointer(self.buttons);
                }
                egui::Event::PointerButton { pos, button, pressed, .. } => {
                    let bit = match button {
                        egui::PointerButton::Primary => 1,
                        egui::PointerButton::Middle => 2,
                        egui::PointerButton::Secondary => 4,
                        _ => continue,
                    };
                    if pressed && over {
                        self.buttons |= bit;
                    } else if !pressed && self.buttons & bit != 0 {
                        self.buttons &= !bit;
                    } else {
                        continue;
                    }
                    self.pos = to_remote(pos);
                    self.pointer(self.buttons);
                }
                egui::Event::MouseWheel { unit, delta, .. } if over => {
                    self.wheel += match unit {
                        egui::MouseWheelUnit::Point => delta / 40.0,
                        egui::MouseWheelUnit::Line => delta,
                        egui::MouseWheelUnit::Page => delta * 5.0,
                    };
                    for (v, plus, minus) in
                        [(&mut self.wheel.y, 8, 16), (&mut self.wheel.x, 32, 64)]
                    {
                        let n = v.trunc();
                        *v -= n;
                        let bit = if n > 0.0 { plus } else { minus };
                        let (x, y) = self.pos;
                        for _ in 0..(n.abs() as u32).min(20) {
                            for buttons in [self.buttons | bit, self.buttons] {
                                self.session.send(Out::Pointer { x, y, buttons });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn overlay(&mut self, ctx: &egui::Context, area: egui::Rect, out: &mut Response) {
        let state = self.session.state();
        if let State::Connected { .. } = state {
            if let Some(p) = self.to_save.take() {
                self.conn.password = protect(&p);
                out.changed = true;
            }
            self.focus_password = true;
            if self.tex.is_some() {
                return;
            }
        }
        let dim = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::unique("velo")));
        dim.rect_filled(area, 0.0, Color32::from_black_alpha(150));
        egui::Area::new(egui::Id::unique("estado"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_CENTER)
            .fixed_pos(area.center())
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(super::PANEL)
                    .stroke(egui::Stroke::new(1.0, Color32::from_rgb(62, 67, 79)))
                    .corner_radius(10)
                    .inner_margin(22)
                    .show(ui, |ui| {
                        ui.set_width(360.0);
                        self.card(ui, state, out);
                    });
            });
    }

    fn card(&mut self, ui: &mut egui::Ui, state: State, out: &mut Response) {
        let title = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).size(19.0).strong());
        };
        let had_picture = self.tex.is_some();
        match state {
            State::Connected { .. } => {
                let f = self.session.framebuffer().lock().unwrap();
                title(ui, "Pantalla demasiado grande");
                ui.label(format!("Esta tarjeta gráfica no puede mostrar {}×{}.", f.w, f.h));
            }
            State::Connecting { attempt, last_error } => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(ACCENT));
                    title(ui, if had_picture { "Reconectando…" } else { "Conectando…" });
                });
                ui.label(RichText::new(self.conn.address()).color(MUTED));
                if let Some(e) = last_error {
                    ui.label(e);
                    ui.label(RichText::new(format!("Intento {attempt}")).color(MUTED));
                }
                self.cancel(ui, out);
            }
            State::Waiting { attempt, next, error } => {
                let left = next.saturating_duration_since(Instant::now());
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(ACCENT));
                    title(ui, if had_picture { "Reconectando…" } else { "Esperando al equipo…" });
                });
                ui.label(error);
                let s = left.as_secs_f32().ceil() as u32;
                let t = format!("Intento {attempt} en {s} s. Seguirá probando hasta que responda.");
                ui.label(RichText::new(t).color(MUTED));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Reintentar ahora")).clicked() {
                        self.session.retry_now();
                    }
                    self.cancel(ui, out);
                });
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            State::NeedPassword { error } => {
                self.to_save = None;
                title(ui, "Contraseña de VNC");
                ui.label(RichText::new(self.conn.title()).color(MUTED));
                if let Some(e) = error {
                    ui.colored_label(RED, e);
                }
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(f32::INFINITY)
                        .margin(egui::Margin::symmetric(10, 7)),
                );
                if std::mem::take(&mut self.focus_password) {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if CAN_SAVE_PASSWORDS {
                    ui.checkbox(&mut self.remember, "Recordar en este equipo");
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Conectar")).clicked() || enter {
                        let p = std::mem::take(&mut self.password);
                        self.to_save = (self.remember && CAN_SAVE_PASSWORDS).then(|| p.clone());
                        self.focus_password = true;
                        self.session.password(p);
                    }
                    self.cancel(ui, out);
                });
            }
            State::Down { error } => {
                title(ui, "Desconectado");
                ui.label(error);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Conectar de nuevo")).clicked() {
                        self.session.retry_now();
                    }
                    self.cancel(ui, out);
                });
            }
            State::Closed => {
                title(ui, "Conexión cerrada");
                self.cancel(ui, out);
            }
        }
    }

    fn cancel(&self, ui: &mut egui::Ui, out: &mut Response) {
        if ui.button("Cerrar").clicked() {
            out.close = true;
        }
    }

    pub fn save_thumbnail(&self, store: &Store) {
        let f = self.session.framebuffer().lock().unwrap();
        // Una pantalla sin recibir aún sería una miniatura negra.
        if f.w == 0 || f.h == 0 || f.data.chunks(4).all(|p| p[..3] == [0; 3]) {
            return;
        }
        let k = (f.w as f32 / 480.0).max(f.h as f32 / 270.0).max(1.0);
        let (w, h) = (((f.w as f32 / k) as usize).max(1), ((f.h as f32 / k) as usize).max(1));
        let mut px = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                // Media del bloque de origen.
                let range = |i: usize, n: usize| {
                    let a = (i as f32 * k) as usize;
                    a..(((i + 1) as f32 * k) as usize).clamp(a + 1, n)
                };
                let (mut sum, mut n) = ([0u32; 3], 0);
                for sy in range(y, f.h) {
                    for sx in range(x, f.w) {
                        let o = (sy * f.w + sx) * 4;
                        (0..3).for_each(|c| sum[c] += f.data[o + c] as u32);
                        n += 1;
                    }
                }
                px.extend(sum.map(|s| (s / n) as u8));
            }
        }
        drop(f);
        let Ok(file) = std::fs::File::create(store.thumb(&self.conn.id)) else { return };
        let mut e = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
        e.set_color(png::ColorType::Rgb);
        if let Ok(mut w) = e.write_header() {
            let _ = w.write_image_data(&px);
        }
    }
}

pub fn load_thumbnail(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut r = png::Decoder::new(file).read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let i = r.next_frame(&mut buf).ok()?;
    if i.color_type != png::ColorType::Rgb || i.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let img = ColorImage::from_rgb([i.width as usize, i.height as usize], &buf[..i.buffer_size()]);
    Some(ctx.load_texture("miniatura", img, TextureOptions::LINEAR))
}
