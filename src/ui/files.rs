//! Panel lateral con los archivos del equipo remoto.
use super::theme::{self, *};
use crate::files::{KNOWN, Conflict, Dest, Files, Status, civil, file_name, join, parent, pretty};
use crate::rfb::ext::Entry;
use eframe::egui::{self, Color32, FontId, Key, RichText, Sense, Vec2};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Lo que necesita la ventana: diálogos del sistema y portapapeles.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Paste,
    PickFiles,
    PickFolder,
    DownloadTo(Vec<(String, bool)>),
}

#[derive(Default)]
pub struct Response {
    pub ask: Option<Ask>,
    pub close: bool,
    /// Hay un cuadro abierto que necesita el teclado.
    pub modal: bool,
}

#[derive(Default)]
pub struct Panel {
    path: String,
    selected: HashSet<String>,
    /// Última fila pulsada, para seleccionar con Mayús.
    anchor: Option<usize>,
    dialog: Option<Dialog>,
    ctrl: Option<Instant>,
}

enum Dialog {
    NewFolder { name: String, focus: bool },
    Rename { from: String, name: String, focus: bool },
    Delete(Vec<(String, bool)>),
}

const ROW: f32 = 32.0;

/// Carpeta Descargas local, o la del usuario si no existe.
pub fn downloads() -> Option<PathBuf> {
    let d = directories::UserDirs::new()?;
    Some(d.download_dir().unwrap_or(d.home_dir()).to_owned())
}

impl Panel {
    /// `focused`: el teclado es del panel y no del equipo remoto.
    pub fn show(&mut self, ui: &mut egui::Ui, files: &Files, live: bool, focused: bool) -> Response {
        let mut out = Response::default();
        let st = files.status();
        if st.path != self.path {
            self.path = st.path.clone();
            self.selected.clear();
            self.anchor = None;
        }
        self.selected.retain(|n| st.entries.iter().any(|e| e.name == *n));

        ui.horizontal(|ui| {
            ui.label(RichText::new("Archivos remotos").font(bold(15.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                out.close = tool(ui, ico::CLOSE, "Cerrar el panel", false).clicked();
                if st.loading {
                    ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                }
            });
        });
        ui.add_enabled_ui(live, |ui| {
            self.location(ui, files, &st);
            self.actions(ui, files, &st, &mut out);
            egui::Panel::bottom("transferencia")
                .frame(egui::Frame::new().inner_margin(egui::Margin { top: 8, ..Default::default() }))
                .show_separator_line(false)
                .show(ui, |ui| progress(ui, files, &st));
            egui::Frame::new().fill(BG).corner_radius(10).inner_margin(4).show(ui, |ui| {
                self.list(ui, files, &st, &mut out);
            });
        });
        let ctx = ui.ctx().clone();
        if live {
            if focused && self.dialog.is_none() && st.conflict.is_none() {
                self.keys(&ctx, files, &st, &mut out);
            }
            out.modal |= self.dialogs(&ctx, files, &st);
        } else {
            self.dialog = None;
        }
        out
    }

    fn at_root(&self) -> bool {
        self.path == "/" || self.path.is_empty()
    }

    fn picked(&self, st: &Status) -> Vec<(String, bool)> {
        st.entries
            .iter()
            .filter(|e| self.selected.contains(&e.name))
            .map(|e| (join(&st.path, &e.name), e.dir))
            .collect()
    }

    fn location(&self, ui: &mut egui::Ui, files: &Files, st: &Status) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_enabled_ui(!self.at_root(), |ui| {
                if tool(ui, ico::UP, "Subir a la carpeta superior", false).clicked() {
                    files.open(Some(parent(&st.path)));
                }
            });
            let width = ui.available_width() - 36.0;
            egui::Frame::new().fill(BG).corner_radius(8).inner_margin(egui::Margin::symmetric(6, 0)).show(
                ui,
                |ui| {
                    ui.set_width(width - 12.0);
                    egui::ScrollArea::horizontal()
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .stick_to_right(true)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                let mut full = String::new();
                                let parts = st.path.split('/').filter(|p| !p.is_empty());
                                for (n, p) in std::iter::once("Equipo").chain(parts).enumerate() {
                                    if n > 0 {
                                        ui.label(RichText::new("›").color(MUTED));
                                        full = format!("{full}/{p}");
                                    }
                                    let b = egui::Button::new(p).frame(false).min_size(Vec2::ZERO);
                                    if ui.add(b).clicked() {
                                        files.open(Some(if n == 0 { "/".into() } else { full.clone() }));
                                    }
                                }
                            });
                        });
                },
            );
            if tool(ui, ico::REFRESH, "Actualizar", false).clicked() {
                files.open((!st.path.is_empty()).then(|| st.path.clone()));
            }
        });
    }

    fn actions(&mut self, ui: &mut egui::Ui, files: &Files, st: &Status, out: &mut Response) {
        let picked = self.picked(st);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_enabled_ui(!self.at_root(), |ui| {
                let up = tool(ui, ico::UPLOAD, "Subir a esta carpeta", false);
                if cfg!(windows) {
                    out.modal |= menu(&up, false, |ui| {
                        if item(ui, ico::FILE, "Archivos…").clicked() {
                            out.ask = Some(Ask::PickFiles);
                        }
                        if item(ui, ico::FOLDER, "Una carpeta…").clicked() {
                            out.ask = Some(Ask::PickFolder);
                        }
                    });
                }
                ui.add_enabled_ui(!picked.is_empty(), |ui| {
                    if tool(ui, ico::DOWNLOAD, "Bajar a Descargas", false).clicked() {
                        download(files, picked.clone());
                    }
                });
                separator(ui);
                ui.add_enabled_ui(!picked.is_empty(), |ui| {
                    let hint = "Copiar, para pegar en este equipo (Ctrl+C)";
                    if tool(ui, ico::COPY, hint, false).clicked() {
                        files.download(picked.clone(), Dest::Clipboard);
                    }
                });
                if tool(ui, ico::PASTE, "Pegar aquí lo copiado en este equipo (Ctrl+V)", false).clicked() {
                    out.ask = Some(Ask::Paste);
                }
                separator(ui);
                if tool(ui, ico::NEW_FOLDER, "Carpeta nueva", false).clicked() {
                    self.dialog = Some(Dialog::NewFolder { name: String::new(), focus: true });
                }
                ui.add_enabled_ui(picked.len() == 1, |ui| {
                    if tool(ui, ico::RENAME, "Cambiar el nombre (F2)", false).clicked() {
                        self.rename(&picked[0].0);
                    }
                });
                ui.add_enabled_ui(!picked.is_empty(), |ui| {
                    if tool(ui, ico::TRASH, "Eliminar (Supr)", false).clicked() {
                        self.dialog = Some(Dialog::Delete(picked.clone()));
                    }
                });
            });
        });
    }

    fn rename(&mut self, path: &str) {
        let name = file_name(path).to_owned();
        self.dialog = Some(Dialog::Rename { from: path.into(), name, focus: true });
    }

    fn list(&mut self, ui: &mut egui::Ui, files: &Files, st: &Status, out: &mut Response) {
        if st.entries.is_empty() {
            ui.centered_and_justified(|ui| {
                let t = if st.loading { "Leyendo la carpeta…" } else { "Carpeta vacía" };
                ui.label(RichText::new(t).color(MUTED));
            });
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().id_salt(&st.path).auto_shrink(false).show_rows(
            ui,
            ROW,
            st.entries.len(),
            |ui, range| {
                for n in range {
                    let e = &st.entries[n];
                    let r = self.row(ui, e);
                    let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                    if r.secondary_clicked() && !self.selected.contains(&e.name) {
                        self.selected = [e.name.clone()].into();
                        self.anchor = Some(n);
                    }
                    if r.double_clicked() {
                        self.activate(files, st, e);
                    } else if r.clicked() {
                        if shift && let Some(a) = self.anchor {
                            let span = a.min(n)..=a.max(n).min(st.entries.len() - 1);
                            self.selected = st.entries[span].iter().map(|e| e.name.clone()).collect();
                        } else if ctrl {
                            if !self.selected.remove(&e.name) {
                                self.selected.insert(e.name.clone());
                            }
                            self.anchor = Some(n);
                        } else {
                            self.selected = [e.name.clone()].into();
                            self.anchor = Some(n);
                        }
                    }
                    if self.at_root() {
                        continue;
                    }
                    r.context_menu(|ui| {
                        out.modal = true;
                        ui.set_width(230.0);
                        let picked = self.picked(st);
                        if item(ui, ico::DOWNLOAD, "Bajar a Descargas").clicked() {
                            download(files, picked.clone());
                            ui.close();
                        }
                        if cfg!(windows) && item(ui, ico::FOLDER_OPEN, "Bajar a otra carpeta…").clicked() {
                            out.ask = Some(Ask::DownloadTo(picked.clone()));
                            ui.close();
                        }
                        if item(ui, ico::COPY, "Copiar").clicked() {
                            files.download(picked.clone(), Dest::Clipboard);
                            ui.close();
                        }
                        if picked.len() == 1 && item(ui, ico::RENAME, "Cambiar el nombre…").clicked() {
                            self.rename(&picked[0].0);
                            ui.close();
                        }
                        if item(ui, ico::TRASH, "Eliminar…").clicked() {
                            self.dialog = Some(Dialog::Delete(picked));
                            ui.close();
                        }
                    });
                }
            },
        );
    }

    fn activate(&self, files: &Files, st: &Status, e: &Entry) {
        let path = join(&st.path, &e.name);
        if e.dir {
            files.open(Some(path));
        } else {
            download(files, vec![(path, false)]);
        }
    }

    fn row(&self, ui: &mut egui::Ui, e: &Entry) -> egui::Response {
        let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click());
        let on = self.selected.contains(&e.name);
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, on, &e.name));
        let p = ui.painter();
        if on || r.hovered() {
            p.rect_filled(rect.shrink2(Vec2::new(0.0, 1.0)), 6.0, if on { TINT } else { CARD });
        }
        let (i, c) = match (e.dir, self.at_root()) {
            (true, true) => (ico::DRIVE, MUTED),
            (true, false) => (ico::FOLDER, AMBER),
            _ => (ico::FILE, MUTED),
        };
        let y = rect.center().y;
        p.text(egui::pos2(rect.min.x + 17.0, y), egui::Align2::CENTER_CENTER, i, icon_font(18.0), c);
        let mut right = rect.max.x - 10.0;
        let mut detail = |t: String, width: f32| {
            let at = egui::pos2(right, y);
            p.text(at, egui::Align2::RIGHT_CENTER, t, FontId::proportional(12.0), MUTED);
            right -= width;
        };
        if !self.at_root() && rect.width() > 330.0 {
            detail(date(e.modified), 78.0);
        }
        if !e.dir {
            detail(size(e.size), 66.0);
        }
        let g = line(p, &e.name, FontId::proportional(13.5), TEXT, right - rect.min.x - 38.0);
        let cut = g.elided;
        p.galley(egui::pos2(rect.min.x + 34.0, y - g.size().y / 2.0), g, TEXT);
        if cut { r.on_hover_text(&e.name) } else { r }
    }

    fn keys(&mut self, ctx: &egui::Context, files: &Files, st: &Status, out: &mut Response) {
        if ctx.input(|i| i.modifiers.command) {
            self.ctrl = Some(Instant::now());
        }
        let ctrl = self.ctrl.is_some_and(|t| t.elapsed() < Duration::from_millis(300));
        let picked = self.picked(st);
        // Con archivos en el portapapeles egui no avisa de Ctrl+V; sí de que
        // se suelta la V.
        let paste = ctrl
            && ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(e, egui::Event::Key { key: Key::V, pressed: false, .. })
                })
            });
        if self.at_root() {
            return;
        }
        if paste {
            out.ask = Some(Ask::Paste);
        }
        let hit = |k| ctx.input(|i| i.key_pressed(k));
        if ctx.input(|i| i.events.contains(&egui::Event::Copy)) && !picked.is_empty() {
            files.download(picked.clone(), Dest::Clipboard);
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::A)) {
            self.selected = st.entries.iter().map(|e| e.name.clone()).collect();
        }
        if hit(Key::Backspace) {
            files.open(Some(parent(&st.path)));
        }
        if hit(Key::F5) {
            files.open(Some(st.path.clone()));
        }
        if hit(Key::Delete) && !picked.is_empty() {
            self.dialog = Some(Dialog::Delete(picked.clone()));
        }
        if hit(Key::F2) && picked.len() == 1 {
            self.rename(&picked[0].0);
        }
        if hit(Key::Enter)
            && picked.len() == 1
            && let Some(e) = st.entries.iter().find(|e| self.selected.contains(&e.name))
        {
            self.activate(files, st, e);
        }
    }

    /// Devuelve si hay un cuadro en pantalla.
    fn dialogs(&mut self, ctx: &egui::Context, files: &Files, st: &Status) -> bool {
        let Some(d) = &mut self.dialog else { return false };
        let mut close = false;
        let m = modal("archivos-dialogo").show(ctx, |ui| {
            ui.set_width(360.0);
            match d {
                Dialog::NewFolder { name, focus } => {
                    ui.heading("Carpeta nueva");
                    if name_field(ui, name, focus, "Crear", &mut close) {
                        files.mkdir(join(&st.path, name.trim()));
                    }
                }
                Dialog::Rename { from, name, focus } => {
                    ui.heading("Cambiar el nombre");
                    if name_field(ui, name, focus, "Cambiar", &mut close) && file_name(from) != name.trim() {
                        files.rename(from.clone(), join(&parent(from), name.trim()));
                    }
                }
                Dialog::Delete(items) => {
                    let what = match &items[..] {
                        [(p, _)] => format!("¿Eliminar «{}»?", file_name(p)),
                        l => format!("¿Eliminar {} elementos?", l.len()),
                    };
                    ui.heading(what);
                    let more = if items.iter().any(|i| i.1) { " con todo lo que contienen las carpetas" } else { "" };
                    ui.label(format!("Se borran del equipo remoto{more}, sin pasar por la papelera."));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(primary("Eliminar").fill(Color32::from_rgb(196, 62, 54))).clicked() {
                            files.delete(std::mem::take(items));
                            close = true;
                        }
                        close |= ui.button("Cancelar").clicked();
                    });
                }
            }
        });
        if close || m.should_close() {
            self.dialog = None;
        }
        true
    }
}

/// Pregunta por un nombre repetido. Sale aunque el panel esté cerrado, porque
/// la copia espera la respuesta. Devuelve si está en pantalla.
pub fn conflict(ctx: &egui::Context, files: &Files, st: &Status) -> bool {
    let Some(name) = &st.conflict else { return false };
        modal("conflicto").show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Ya existe");
            ui.label(format!("En el destino ya hay «{name}»."));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(primary("Conservar los dos")).clicked() {
                    files.resolve(Conflict::KeepBoth);
                }
                if ui.button("Reemplazar").clicked() {
                    files.resolve(Conflict::Replace);
                }
                if ui.button("Cancelar").clicked() {
                    files.resolve(Conflict::Cancel);
                }
            });
        });
    true
}

/// Avance de la copia, para cuando el panel está cerrado.
pub fn floating_progress(ctx: &egui::Context, files: &Files, st: &Status, bottom: egui::Pos2) {
    if st.progress.is_none() {
        return;
    }
    egui::Area::new(egui::Id::unique("avance"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(bottom)
        .show(ctx, |ui| {
            let line = egui::Stroke::new(1.0, BORDER);
            egui::Frame::new().fill(PANEL).stroke(line).corner_radius(12).inner_margin(12).show(ui, |ui| {
                ui.set_width(320.0);
                progress(ui, files, st);
            });
        });
}

/// Campo de nombre con sus botones. `true` al aceptar un nombre válido.
fn name_field(ui: &mut egui::Ui, name: &mut String, focus: &mut bool, ok: &str, close: &mut bool) -> bool {
    let r = ui.add(
        egui::TextEdit::singleline(name)
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(10, 7)),
    );
    text_menu(&r, false);
    if std::mem::take(focus) {
        r.request_focus();
    }
    let t = name.trim();
    let bad = t.contains(|c| r#"\/:*?"<>|"#.contains(c)) || t == "." || t == "..";
    if bad {
        ui.colored_label(RED, r#"No puede contener \ / : * ? " < > |"#);
    }
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    ui.add_space(8.0);
    let mut done = false;
    ui.horizontal(|ui| {
        let valid = !bad && !t.is_empty();
        done = valid && (ui.add_enabled(valid, primary(ok)).clicked() || enter);
        if !valid {
            ui.add_enabled(false, egui::Button::new(ok));
        }
        *close |= ui.button("Cancelar").clicked();
    });
    *close |= done;
    done
}

fn download(files: &Files, items: Vec<(String, bool)>) {
    if let Some(d) = downloads() {
        files.download(items, Dest::Folder(d));
    }
}

fn progress(ui: &mut egui::Ui, files: &Files, st: &Status) {
    let Some(p) = &st.progress else {
        let t = if st.path == "/" || st.path.is_empty() {
            "Abre una carpeta para subir o bajar archivos"
        } else {
            "Arrastra archivos a la ventana para subirlos aquí"
        };
        ui.vertical_centered(|ui| ui.label(RichText::new(t).size(12.0).color(MUTED)));
        return;
    };
    ui.horizontal(|ui| {
        let i = if p.upload { ico::UPLOAD } else { ico::DOWNLOAD };
        ui.label(icon(i, 18.0).color(ACCENT));
        let g = line(ui.painter(), &p.name, FontId::proportional(13.0), TEXT, ui.available_width() - 44.0);
        ui.label(g);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if tool(ui, ico::CLOSE, "Cancelar", false).clicked() {
                files.cancel();
            }
        });
    });
    let done = if p.total == 0 { 1.0 } else { p.done as f32 / p.total as f32 };
    ui.add(egui::ProgressBar::new(done).desired_height(6.0).fill(ACCENT).corner_radius(3));
    let mut t = format!("{} de {}", size(p.done), size(p.total));
    if p.speed > 0.0 {
        t += &format!("  ·  {}/s", size(p.speed as u64));
    }
    ui.label(RichText::new(t).size(12.0).color(theme::MUTED));
}

fn size(n: u64) -> String {
    let mut v = n as f64;
    for u in ["B", "KB", "MB", "GB"] {
        if v < 1024.0 {
            let decimals = usize::from(u != "B" && v < 10.0);
            return format!("{v:.decimals$} {u}").replace('.', ",");
        }
        v /= 1024.0;
    }
    format!("{v:.1} TB").replace('.', ",")
}

fn date(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let (y, m, d, ..) = civil(ms);
    format!("{d:02}/{m:02}/{y}")
}

/// Texto para avisar de adónde va una subida.
pub fn destination(path: Option<&str>) -> String {
    match path.map(|p| (p, p.strip_prefix("~/"))) {
        None | Some((_, Some("Desktop"))) => "al escritorio remoto".into(),
        Some((_, Some(name))) => {
            format!("a {}", KNOWN.iter().find(|k| k.0 == name).map_or(name, |k| k.1))
        }
        Some((p, None)) => format!("a {}", pretty(p)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes() {
        let f = super::size;
        assert_eq!([f(0), f(1023), f(1536), f(20 << 20)], ["0 B", "1023 B", "1,5 KB", "20 MB"]);
        assert_eq!(f(3 << 40), "3,0 TB");
    }
}
