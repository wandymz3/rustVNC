//! Pantalla de inicio: conexión rápida y conexiones guardadas.
use super::theme::*;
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

const CARD_SIZE: Vec2 = Vec2::new(256.0, 206.0);

impl Home {
    pub fn forget_thumbnail(&mut self, id: &str) {
        self.thumbs.remove(id);
    }

    pub fn show(&mut self, ui: &mut egui::Ui, store: &mut Store) -> Option<Action> {
        let mut act = None;
        let frame = egui::Frame::new().fill(BG).inner_margin(28);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            ui.label(RichText::new("Conectar a un equipo").font(bold(24.0)));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let field = egui::TextEdit::singleline(&mut self.address)
                    .hint_text("Dirección, por ejemplo 192.168.1.50")
                    .desired_width((ui.available_width() - 260.0).clamp(160.0, 520.0))
                    .min_size(Vec2::new(0.0, 40.0))
                    .align(egui::Align2::LEFT_CENTER)
                    .margin(egui::Margin::symmetric(14, 8));
                let r = ui.add(field);
                text_menu(&r, false);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if r.changed() {
                    self.error = None;
                }
                if ui.add(primary("Conectar").min_size(Vec2::new(104.0, 40.0))).clicked() || enter {
                    match parse_address(&self.address) {
                        Ok((h, p)) => {
                            self.address.clear();
                            act = Some(Action::Connect(h, p));
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                let new = egui::Button::new("Nueva…").min_size(Vec2::new(84.0, 40.0));
                if ui.add(new).on_hover_text("Guardar una conexión con sus opciones").clicked() {
                    self.edit(Connection::default(), true);
                }
            });
            if let Some(e) = &self.error {
                ui.colored_label(RED, e);
            }
            ui.add_space(20.0);
            if store.list.is_empty() {
                ui.add_space((ui.available_height() / 2.0 - 90.0).max(0.0));
                ui.vertical_centered(|ui| {
                    ui.label(icon(ico::MONITOR, 56.0).color(BORDER));
                    ui.label(RichText::new("Todavía no hay equipos").font(bold(16.0)));
                    ui.label(RichText::new("Aquí aparecerán los equipos a los que te conectes.").color(MUTED));
                });
                return;
            }
            ui.label(RichText::new("Tus equipos").font(bold(16.0)));
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                const GAP: f32 = 16.0;
                ui.spacing_mut().item_spacing = Vec2::splat(GAP);
                let columns = ((ui.available_width() + GAP) / (CARD_SIZE.x + GAP)).max(1.0) as usize;
                for row in store.list.clone().chunks(columns) {
                    ui.horizontal(|ui| {
                        for c in row {
                            if let Some(a) = self.card(ui, store, c) {
                                act = Some(a);
                            }
                        }
                    });
                }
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
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, c.title()));
        let p = ui.painter();
        let round = CornerRadius::same(12);
        let hot = r.hovered() || r.has_focus();
        p.rect_filled(rect, round, if hot { HOVER } else { CARD });
        let pic = egui::Rect::from_min_size(rect.min, Vec2::new(rect.width(), 144.0));
        let top = CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 };
        p.rect_filled(pic, top, Color32::from_rgb(13, 15, 19));
        let ctx = ui.ctx().clone();
        let tex = self
            .thumbs
            .entry(c.id.clone())
            .or_insert_with(|| super::viewer::load_thumbnail(&ctx, &store.thumb(&c.id)));
        if let Some(t) = tex {
            let s = t.resolution_vec2();
            let k = (pic.width() / s.x).min(pic.height() / s.y);
            let at = egui::Rect::from_center_size(pic.center(), s * k);
            // Solo se redondea lo que llega a la esquina.
            let round = if (at.min.x - pic.min.x).abs() < 1.0 && (at.min.y - pic.min.y).abs() < 1.0 {
                top
            } else {
                CornerRadius::ZERO
            };
            egui::Image::new(&*t).corner_radius(round).paint_at(ui, at);
        } else {
            p.text(pic.center(), egui::Align2::CENTER_CENTER, ico::MONITOR, icon_font(52.0), BORDER);
        }
        let (width, color) = if hot { (2.0, ACCENT) } else { (1.0, BORDER) };
        p.rect_stroke(rect, round, egui::Stroke::new(width, color), egui::StrokeKind::Inside);
        let text = |y: f32, t: String, size: egui::FontId, col: Color32| {
            let g = line(p, &t, size, col, rect.width() - 62.0);
            p.galley(egui::pos2(rect.min.x + 14.0, pic.max.y + y), g, col);
        };
        if c.title() == c.address() {
            text(21.0, c.address(), bold(15.0), Color32::WHITE);
        } else {
            text(12.0, c.title(), bold(15.0), Color32::WHITE);
            text(33.0, c.address(), egui::FontId::proportional(12.5), MUTED);
        }

        let at = egui::Rect::from_center_size(
            egui::pos2(rect.max.x - 24.0, pic.max.y + 31.0),
            Vec2::splat(30.0),
        );
        let options = |ui: &mut egui::Ui, me: &mut Self| {
            if item(ui, ico::RENAME, "Editar…").clicked() {
                me.edit(c.clone(), false);
                ui.close();
            }
            if item(ui, ico::TRASH, "Eliminar…").clicked() {
                me.deleting = Some(c.clone());
                ui.close();
            }
        };
        let corner = egui::UiBuilder::new().max_rect(at).id_salt(&c.id);
        let more = tool_sized(&mut ui.new_child(corner), ico::MORE, "Más opciones", false, at.size());
        menu(&more, false, |ui| options(ui, self));
        r.context_menu(|ui| options(ui, self));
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
        let m = modal("editor").show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading(title);
            ui.add_space(6.0);
            egui::Grid::new("campos").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                let w = 270.0;
                ui.label("Dirección");
                let hint = "192.168.1.50 o equipo:5901";
                let address = egui::TextEdit::singleline(&mut e.address);
                text_menu(&ui.add(address.hint_text(hint).desired_width(w)), false);
                ui.end_row();
                ui.label("Nombre");
                let name = egui::TextEdit::singleline(&mut e.conn.name);
                text_menu(&ui.add(name.hint_text("Opcional").desired_width(w)), false);
                ui.end_row();
                ui.label("Contraseña");
                let hint = match (CAN_SAVE_PASSWORDS, e.conn.password.is_some()) {
                    (true, true) => "Guardada; escribe para cambiarla",
                    (true, false) => "Se pedirá al conectar si la dejas vacía",
                    _ => "Solo para esta vez",
                };
                let pw = egui::TextEdit::singleline(&mut e.password);
                text_menu(&ui.add(pw.password(true).hint_text(hint).desired_width(w)), true);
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
                ui.colored_label(RED, err);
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
        let m = modal("eliminar").show(ctx, |ui| {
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
