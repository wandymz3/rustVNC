//! Pantalla de inicio: conexión rápida y conexiones guardadas.
use super::{ACCENT, CARD, MUTED, primary};
use crate::store::{CAN_SAVE_PASSWORDS, Connection, Quality, Store, parse_address, protect};
use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Vec2};
use std::collections::HashMap;

pub enum Action {
    Connect(String, u16),
    Open(Box<Connection>, Option<String>),
    Changed,
}

#[derive(Default)]
pub struct Home {
    address: String,
    error: Option<String>,
    editor: Option<Editor>,
    deleting: Option<Connection>,
    thumbs: HashMap<String, Option<egui::TextureHandle>>,
}

struct Editor {
    conn: Connection,
    address: String,
    password: String,
    is_new: bool,
    error: Option<String>,
}

const CARD_SIZE: Vec2 = Vec2::new(236.0, 186.0);

impl Home {
    pub fn forget_thumbnail(&mut self, id: &str) {
        self.thumbs.remove(id);
    }

    pub fn show(&mut self, ui: &mut egui::Ui, store: &mut Store) -> Option<Action> {
        let mut act = None;
        let frame = egui::Frame::new().fill(super::BG).inner_margin(24);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                let field = egui::TextEdit::singleline(&mut self.address)
                    .hint_text("Dirección del equipo, por ejemplo 192.168.1.50")
                    .desired_width((ui.available_width() - 230.0).clamp(160.0, 460.0))
                    .margin(egui::Margin::symmetric(10, 7));
                let r = ui.add(field);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if r.changed() {
                    self.error = None;
                }
                if ui.add(primary("Conectar")).clicked() || enter {
                    match parse_address(&self.address) {
                        Ok((h, p)) => {
                            self.address.clear();
                            act = Some(Action::Connect(h, p));
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                if ui.button("Nueva…").on_hover_text("Guardar una conexión con opciones").clicked() {
                    self.edit(Connection::default(), true);
                }
            });
            if let Some(e) = &self.error {
                ui.colored_label(Color32::from_rgb(240, 120, 110), e);
            }
            ui.add_space(14.0);
            if store.list.is_empty() {
                ui.label(
                    RichText::new("Aquí aparecerán los equipos a los que te conectes.").color(MUTED),
                );
                return;
            }
            ui.label(RichText::new("Conexiones").size(18.0).strong());
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(14.0);
                    for c in store.list.clone() {
                        if let Some(a) = self.card(ui, store, &c) {
                            act = Some(a);
                        }
                    }
                });
            });
        });
        act.or_else(|| self.editor_window(ui.ctx(), store))
            .or_else(|| self.delete_window(ui.ctx(), store))
    }

    fn edit(&mut self, conn: Connection, is_new: bool) {
        let address = if is_new { String::new() } else { conn.address() };
        self.editor =
            Some(Editor { conn, address, password: String::new(), is_new, error: None });
    }

    fn card(&mut self, ui: &mut egui::Ui, store: &Store, c: &Connection) -> Option<Action> {
        let mut act = None;
        let (rect, r) = ui.allocate_exact_size(CARD_SIZE, Sense::click());
        if !ui.is_rect_visible(rect) {
            return None;
        }
        let p = ui.painter();
        let round = CornerRadius::same(8);
        p.rect_filled(rect, round, CARD);
        let pic = egui::Rect::from_min_size(rect.min, Vec2::new(rect.width(), 132.0));
        let top = CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 };
        p.rect_filled(pic, top, Color32::from_rgb(17, 19, 23));
        let ctx = ui.ctx().clone();
        let tex = self
            .thumbs
            .entry(c.id.clone())
            .or_insert_with(|| super::viewer::load_thumbnail(&ctx, &store.thumb(&c.id)));
        if let Some(t) = tex {
            let s = t.resolution_vec2();
            let k = (pic.width() / s.x).min(pic.height() / s.y);
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            let at = egui::Rect::from_center_size(pic.center(), s * k);
            p.image(t.id(), at, uv, Color32::WHITE);
        } else {
            // Un monitor dibujado, mientras no haya captura.
            let m = egui::Rect::from_center_size(pic.center() - Vec2::new(0.0, 5.0), Vec2::new(62.0, 40.0));
            let line = egui::Stroke::new(2.0, Color32::from_rgb(80, 86, 98));
            p.rect_stroke(m, 4.0, line, egui::StrokeKind::Middle);
            p.line_segment([m.center_bottom(), m.center_bottom() + Vec2::new(0.0, 9.0)], line);
            let base = m.center_bottom() + Vec2::new(0.0, 9.0);
            p.line_segment([base - Vec2::new(13.0, 0.0), base + Vec2::new(13.0, 0.0)], line);
        }
        if r.hovered() {
            let s = egui::Stroke::new(2.0, ACCENT);
            p.rect_stroke(rect, round, s, egui::StrokeKind::Inside);
        }
        let text = |y: f32, t: String, size: f32, col| {
            let mut job = egui::text::LayoutJob::simple_singleline(
                t,
                egui::FontId::proportional(size),
                col,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 56.0);
            let g = p.layout_job(job);
            p.galley(egui::pos2(rect.min.x + 12.0, pic.max.y + y), g, col);
        };
        if c.title() == c.address() {
            text(17.0, c.address(), 15.0, Color32::WHITE);
        } else {
            text(8.0, c.title(), 15.0, Color32::WHITE);
            text(29.0, c.address(), 12.5, MUTED);
        }

        let at = egui::Rect::from_center_size(
            egui::pos2(rect.max.x - 22.0, pic.max.y + 27.0),
            Vec2::splat(26.0),
        );
        let menu = |ui: &mut egui::Ui, me: &mut Self| {
            if ui.button("Editar…").clicked() {
                me.edit(c.clone(), false);
                ui.close();
            }
            if ui.button("Eliminar…").clicked() {
                me.deleting = Some(c.clone());
                ui.close();
            }
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
            ui.menu_button("…", |ui| menu(ui, self));
        });
        r.context_menu(|ui| menu(ui, self));
        if r.clicked() {
            act = Some(Action::Open(Box::new(c.clone()), None));
        }
        act
    }

    fn editor_window(&mut self, ctx: &egui::Context, store: &mut Store) -> Option<Action> {
        let e = self.editor.as_mut()?;
        let mut act = None;
        let mut done = false;
        let title = if e.is_new { "Nueva conexión" } else { "Editar conexión" };
        let m = egui::Modal::new(egui::Id::unique("editor")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading(title);
            ui.add_space(6.0);
            egui::Grid::new("campos").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                let w = 270.0;
                ui.label("Dirección");
                let hint = "192.168.1.50 o equipo:5901";
                ui.add(egui::TextEdit::singleline(&mut e.address).hint_text(hint).desired_width(w));
                ui.end_row();
                ui.label("Nombre");
                let name = egui::TextEdit::singleline(&mut e.conn.name);
                ui.add(name.hint_text("Opcional").desired_width(w));
                ui.end_row();
                ui.label("Contraseña");
                let hint = match (CAN_SAVE_PASSWORDS, e.conn.password.is_some()) {
                    (true, true) => "Guardada; escribe para cambiarla",
                    (true, false) => "Se pedirá al conectar si la dejas vacía",
                    _ => "Solo para esta vez",
                };
                let pw = egui::TextEdit::singleline(&mut e.password);
                ui.add(pw.password(true).hint_text(hint).desired_width(w));
                ui.end_row();
                ui.label("Calidad");
                egui::ComboBox::from_id_salt("calidad").selected_text(e.conn.quality.label()).show_ui(
                    ui,
                    |ui| {
                        for q in Quality::ALL {
                            ui.selectable_value(&mut e.conn.quality, q, q.label());
                        }
                    },
                );
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.checkbox(&mut e.conn.auto_reconnect, "Reconectar automáticamente si se corta");
            ui.checkbox(&mut e.conn.view_only, "Solo ver, sin controlar");
            ui.checkbox(&mut e.conn.clipboard, "Compartir el portapapeles");
            if e.conn.password.is_some() && ui.button("Olvidar contraseña guardada").clicked() {
                e.conn.password = None;
            }
            if let Some(err) = &e.error {
                ui.colored_label(Color32::from_rgb(240, 120, 110), err);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let connect = ui.add(primary("Guardar y conectar")).clicked();
                let save = ui.button("Guardar").clicked();
                if ui.button("Cancelar").clicked() {
                    done = true;
                }
                if !(connect || save) {
                    return;
                }
                match parse_address(&e.address) {
                    Err(err) => e.error = Some(err),
                    Ok((h, p)) => {
                        (e.conn.host, e.conn.port) = (h, p);
                        let typed = (!e.password.is_empty()).then(|| e.password.clone());
                        if let Some(pw) = &typed {
                            e.conn.password = protect(pw);
                        }
                        done = true;
                        match store.get_mut(&e.conn.id) {
                            Some(c) => *c = e.conn.clone(),
                            None => store.put_first(e.conn.clone()),
                        }
                        act = Some(if connect {
                            Action::Open(Box::new(e.conn.clone()), typed)
                        } else {
                            Action::Changed
                        });
                    }
                }
            });
        });
        if done || m.should_close() {
            self.editor = None;
        }
        act
    }

    fn delete_window(&mut self, ctx: &egui::Context, store: &mut Store) -> Option<Action> {
        let c = self.deleting.clone()?;
        let mut act = None;
        let m = egui::Modal::new(egui::Id::unique("eliminar")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading(format!("¿Eliminar «{}»?", c.title()));
            ui.label("Se borran sus opciones y la contraseña guardada.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(primary("Eliminar")).clicked() {
                    store.remove(&c.id);
                    self.thumbs.remove(&c.id);
                    act = Some(Action::Changed);
                }
                if ui.button("Cancelar").clicked() {
                    self.deleting = None;
                }
            });
        });
        if act.is_some() || m.should_close() {
            self.deleting = None;
        }
        act
    }
}
