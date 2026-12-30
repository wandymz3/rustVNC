//! Pantalla de inicio: conexión rápida y conexiones guardadas.
use super::theme::*;
use crate::store::{CAN_SAVE_PASSWORDS, Connection, Quality, Store, parse_address, protect};
use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Vec2};
use crate::lan::{self, Scan};
use std::collections::{HashMap, HashSet};

pub enum Action {
    Connect(String, u16),
    Open(Box<Connection>, Option<String>),
    /// Encender por la red y conectar.
    Wake(Box<Connection>),
    Changed,
}

#[derive(Default)]
pub struct Home {
    address: String,
    error: Option<String>,
    editor: Option<Editor>,
    deleting: Option<Connection>,
    thumbs: HashMap<String, Option<egui::TextureHandle>>,
    search: String,
    /// Grupos plegados.
    folded: HashSet<String>,
    scan: Option<Scan>,
}

struct Editor {
    conn: Connection,
    address: String,
    password: String,
    mac: String,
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
                    .desired_width((ui.available_width() - 400.0).clamp(160.0, 520.0))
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
                let find = egui::Button::new("Buscar en la red").min_size(Vec2::new(130.0, 40.0));
                if ui.add(find).on_hover_text("Buscar equipos con VNC en tu red").clicked() {
                    self.look_around(ui.ctx());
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
            ui.horizontal(|ui| {
                ui.label(RichText::new("Tus equipos").font(bold(16.0)));
                ui.add_space(12.0);
                ui.label(icon(ico::SEARCH, 17.0).color(MUTED));
                let field = egui::TextEdit::singleline(&mut self.search).hint_text("Buscar por nombre, dirección o grupo");
                let r = ui.add(field.desired_width(300.0).margin(egui::Margin::symmetric(10, 6)));
                text_menu(&r, false);
                if (r.has_focus() || r.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.search.clear();
                }
            });
            let list: Vec<_> = store.list.iter().filter(|c| c.matches(&self.search)).cloned().collect();
            if list.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new("Ningún equipo coincide con la búsqueda.").color(MUTED));
                return;
            }
            // Sin grupo, al final. Si no hay grupos, no hay títulos.
            let mut groups = store.groups();
            let titles = !groups.is_empty();
            groups.push(String::new());
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                const GAP: f32 = 16.0;
                ui.spacing_mut().item_spacing = Vec2::splat(GAP);
                let columns = ((ui.available_width() + GAP) / (CARD_SIZE.x + GAP)).max(1.0) as usize;
                for g in groups {
                    let members: Vec<_> = list.iter().filter(|c| c.group == g).collect();
                    // Al buscar se ve todo lo que coincide, aunque esté plegado.
                    if members.is_empty() || (titles && !self.group_title(ui, &g, members.len())) {
                        continue;
                    }
                    for row in members.chunks(columns) {
                        ui.horizontal(|ui| {
                            for c in row {
                                if let Some(a) = self.card(ui, store, c) {
                                    act = Some(a);
                                }
                            }
                        });
                    }
                }
            });
        });
        act.or_else(|| self.editor_window(ui.ctx(), store))
            .or_else(|| self.delete_window(ui.ctx(), store))
            .or_else(|| self.scan_window(ui.ctx(), store))
    }

    /// Devuelve si el grupo está desplegado.
    fn group_title(&mut self, ui: &mut egui::Ui, g: &str, n: usize) -> bool {
        let open = !self.folded.contains(g) || !self.search.trim().is_empty();
        let name = if g.is_empty() { "Sin grupo" } else { g };
        let font = bold(14.0);
        let galley = line(ui.painter(), &format!("{name}  ·  {n}"), font, TEXT, ui.available_width() - 40.0);
        let (rect, r) = ui.allocate_exact_size(Vec2::new(galley.size().x + 34.0, 26.0), Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, name));
        let p = ui.painter();
        if r.hovered() || r.has_focus() {
            p.rect_filled(rect, 6.0, HOVER);
        }
        let arrow = if open { ico::OPEN } else { ico::CLOSED };
        let mid = rect.left_center();
        p.text(mid + Vec2::new(13.0, 0.0), egui::Align2::CENTER_CENTER, arrow, icon_font(14.0), MUTED);
        p.galley(egui::pos2(mid.x + 26.0, mid.y - galley.size().y / 2.0), galley, TEXT);
        if r.clicked() && !self.folded.remove(g) {
            self.folded.insert(g.to_owned());
        }
        open
    }

    fn look_around(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.scan = Some(Scan::start(move || ctx.request_repaint()));
    }

    fn scan_window(&mut self, ctx: &egui::Context, store: &Store) -> Option<Action> {
        let scan = self.scan.as_ref()?;
        let (found, finished) = (scan.found(), scan.finished());
        let mut act = None;
        let (mut close, mut again) = (false, false);
        let m = modal("red").show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Equipos con VNC en tu red");
            ui.add_space(4.0);
            if !finished {
                ui.add(egui::ProgressBar::new(scan.progress()).desired_height(6.0).fill(ACCENT));
            } else if found.is_empty() {
                ui.label(
                    "No se ha encontrado ninguno. Comprueba que el servidor VNC esté en marcha y \
                     que su cortafuegos lo permita. Se busca en los puertos 5900 y 5901.",
                );
            }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for f in &found {
                    let host = f.ip.to_string();
                    let c = Connection { host: host.clone(), port: f.port, ..Default::default() };
                    let saved = store.list.iter().find(|s| s.port == f.port && {
                        let known = f.name.as_ref().is_some_and(|n| s.host.eq_ignore_ascii_case(n));
                        s.host == host || known
                    });
                    let text = match (saved, &f.name) {
                        (Some(s), _) if s.title() != c.address() => format!("{}  ·  {}", s.title(), c.address()),
                        (_, Some(n)) => format!("{n}  ·  {}", c.address()),
                        _ => c.address(),
                    };
                    let i = if saved.is_some() { ico::DONE } else { ico::MONITOR };
                    let hint = if saved.is_some() { "Ya está en tus equipos. Conectar" } else { "Conectar" };
                    if item(ui, i, &text).on_hover_text(hint).clicked() {
                        let name = f.name.clone().unwrap_or_default();
                        let new = || Connection { name, ..c };
                        act = Some(Action::Open(Box::new(saved.cloned().unwrap_or_else(new)), None));
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                close = ui.button("Cerrar").clicked();
                again = finished && ui.button("Buscar otra vez").clicked();
            });
        });
        if close || act.is_some() || m.should_close() {
            self.scan = None;
        } else if again {
            self.look_around(ctx);
        }
        act
    }

    fn edit(&mut self, conn: Connection, is_new: bool) {
        let address = if is_new { String::new() } else { conn.address() };
        let mac = conn.mac.clone().unwrap_or_default();
        self.editor =
            Some(Editor { conn, address, password: String::new(), mac, is_new, error: None });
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
        let mut wake = false;
        let mut options = |ui: &mut egui::Ui, me: &mut Self| {
            let known = c.mac.as_deref().and_then(lan::parse_mac).is_some();
            ui.add_enabled_ui(known, |ui| {
                let r = item(ui, ico::POWER, "Encender y conectar").on_disabled_hover_text(
                    "Falta su dirección MAC. Se guarda sola al conectar dentro de tu red, \
                     o puedes escribirla en «Editar».",
                );
                if r.clicked() {
                    wake = true;
                    ui.close();
                }
            });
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
        if wake {
            act = Some(Action::Wake(Box::new(c.clone())));
        } else if r.clicked() {
            act = Some(Action::Open(Box::new(c.clone()), None));
        }
        act
    }

    fn editor_window(&mut self, ctx: &egui::Context, store: &mut Store) -> Option<Action> {
        let e = self.editor.as_mut()?;
        let mut act = None;
        let mut done = false;
        let groups = store.groups();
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
                ui.label("Grupo");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let group = egui::TextEdit::singleline(&mut e.conn.group);
                    let room = if groups.is_empty() { w } else { w - 36.0 };
                    text_menu(&ui.add(group.hint_text("Opcional").desired_width(room)), false);
                    if !groups.is_empty() {
                        let r = tool(ui, ico::OPEN, "Elegir un grupo", false);
                        menu(&r, false, |ui| {
                            for g in &groups {
                                if entry(ui, ico::FOLDER, g, e.conn.group == *g).clicked() {
                                    e.conn.group = g.clone();
                                }
                            }
                        });
                    }
                });
                ui.end_row();
                ui.label("MAC");
                let mac = egui::TextEdit::singleline(&mut e.mac).desired_width(w);
                let r = ui.add(mac.hint_text("Se averigua sola al conectar"));
                text_menu(&r, false);
                r.on_hover_text("Dirección física del equipo, para encenderlo por la red (Wake-on-LAN)");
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
                let mac = lan::parse_mac(&e.mac);
                if mac.is_none() && !e.mac.trim().is_empty() {
                    e.error = Some("La MAC son 12 cifras y letras, como 00:1A:2B:3C:4D:5E".into());
                    return;
                }
                match parse_address(&e.address) {
                    Err(err) => e.error = Some(err),
                    Ok((h, p)) => {
                        e.conn.mac = mac.map(lan::show_mac);
                        e.conn.group = e.conn.group.trim().to_owned();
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
