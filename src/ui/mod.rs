//! Ventana principal: pestaña de inicio más una por sesión.
mod clipboard;
mod files;
mod home;
mod theme;
mod view;
mod viewer;

use crate::input::{KeyEvent, sym};
use crate::input::fallback;
use crate::session::{Config, Policy, Session};
use crate::store::{Connection, Store, unprotect};
use crate::update::{self, Release};
use clipboard::Clipboard;
use eframe::egui::{self, Color32, RichText, Vec2, ViewportCommand};
use files::Ask;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use theme::*;
use viewer::Tab;

/// Lo elegido en un cuadro de Windows, para la conexión con ese id.
#[cfg_attr(not(windows), allow(dead_code))]
enum Picked {
    Upload(Vec<PathBuf>, Option<String>),
    Download(Vec<(String, bool)>, PathBuf),
}

pub struct App {
    store: Store,
    home: home::Home,
    tabs: Vec<Tab>,
    current: Option<usize>,
    fullscreen: bool,
    notice: Option<String>,
    clipboard: Clipboard,
    ctrl: bool,
    /// Ctrl+V convertido en una subida: la V no debe llegar al remoto.
    hold_v: bool,
    #[allow(clippy::type_complexity)]
    picked: (Sender<(String, Picked)>, Receiver<(String, Picked)>),
    #[cfg(windows)]
    keys: Receiver<KeyEvent>,
    keyboard: fallback::Keyboard,
    /// El teclado llega por egui: siempre fuera de Windows, y allí solo
    /// mientras el gancho no responda.
    by_events: bool,
    pending_keys: Vec<KeyEvent>,
    /// Capturas guardadas en otro hilo, por id de conexión.
    #[allow(clippy::type_complexity)]
    saved: (Sender<(String, Result<PathBuf, String>)>, Receiver<(String, Result<PathBuf, String>)>),
    news: News,
    updates: (Sender<News>, Receiver<News>),
}

/// Versiones nuevas.
#[derive(Default)]
enum News {
    #[default]
    None,
    /// Consultada a mano: se dice que no hay nada nuevo.
    UpToDate,
    Asking,
    Available(Release),
    Installing(Release),
    /// Instalada: hay que abrir este programa y cerrar el actual.
    Installed(PathBuf),
    Failed(String),
}

impl App {
    pub fn new(cc: &eframe::CreationContext, open: Option<(String, u16)>) -> Self {
        theme::install(&cc.egui_ctx);
        let (store, notice) = Store::load();
        #[cfg(windows)]
        let keys = {
            let ctx = cc.egui_ctx.clone();
            crate::input::windows::install(move || ctx.request_repaint())
        };
        let mut app = Self {
            store,
            home: Default::default(),
            tabs: vec![],
            current: None,
            fullscreen: false,
            notice,
            clipboard: Clipboard::new(),
            ctrl: false,
            hold_v: false,
            picked: channel(),
            #[cfg(windows)]
            keys,
            keyboard: Default::default(),
            by_events: cfg!(not(windows)),
            pending_keys: vec![],
            saved: channel(),
            news: News::None,
            updates: channel(),
        };
        update::clean();
        app.look_for_updates(&cc.egui_ctx, false);
        if let Some((host, port)) = open {
            app.connect_to(&cc.egui_ctx, host, port);
        }
        app
    }

    /// `asked`: a petición; si no, solo se avisa cuando hay algo nuevo.
    fn look_for_updates(&mut self, ctx: &egui::Context, asked: bool) {
        if asked {
            self.news = News::Asking;
        }
        self.in_background(ctx, move || match update::check() {
            Ok(Some(r)) => News::Available(r),
            Ok(None) if asked => News::UpToDate,
            Err(e) if asked => News::Failed(e),
            _ => News::None,
        });
    }

    fn in_background(&self, ctx: &egui::Context, f: impl FnOnce() -> News + Send + 'static) {
        let (tx, ctx) = (self.updates.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }

    /// Al pie de la pantalla de inicio.
    fn version_bar(&mut self, ui: &mut egui::Ui) {
        let mut next = None;
        let link = |ui: &mut egui::Ui, t: &str| ui.link(RichText::new(t).size(12.5)).clicked();
        let text = |t: String| RichText::new(t).size(12.5).color(MUTED);
        ui.horizontal(|ui| {
            ui.label(text(format!("RustVNC {}", env!("CARGO_PKG_VERSION"))));
            match &self.news {
                News::None | News::UpToDate => {
                    if matches!(self.news, News::UpToDate) {
                        ui.label(text("Es la última versión.".into()));
                    }
                    if link(ui, "Buscar versiones nuevas") {
                        next = Some(true);
                    }
                }
                News::Asking => drop(ui.label(text("Buscando versiones nuevas…".into()))),
                News::Available(r) => {
                    ui.label(RichText::new(format!("Ya está la versión {}", r.version)).color(ACCENT));
                    let hint = "Se descarga, sustituye a esta y vuelve a abrirse. Cierra las sesiones abiertas.";
                    if ui.add(primary("Actualizar")).on_hover_text(hint).clicked() {
                        next = Some(false);
                    }
                    ui.hyperlink_to(RichText::new("Ver novedades").size(12.5), update::PAGE);
                }
                News::Installing(r) => {
                    ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                    ui.label(text(format!("Descargando la versión {}…", r.version)));
                }
                News::Installed(_) => {}
                News::Failed(e) => {
                    ui.label(RichText::new(e).size(12.5).color(RED));
                    if link(ui, "Reintentar") {
                        next = Some(true);
                    }
                    ui.hyperlink_to(RichText::new("Descargar a mano").size(12.5), update::PAGE);
                }
            }
        });
        match next {
            Some(true) => self.look_for_updates(ui.ctx(), true),
            Some(false) => {
                if let News::Available(r) = std::mem::take(&mut self.news) {
                    self.news = News::Installing(r.clone());
                    self.in_background(ui.ctx(), move || match update::install(&r) {
                        Ok(p) => News::Installed(p),
                        Err(e) => News::Failed(e),
                    });
                }
            }
            None => {}
        }
    }

    fn connect_to(&mut self, ctx: &egui::Context, host: String, port: u16) {
        let known = self.store.list.iter().find(|c| c.host == host && c.port == port).cloned();
        self.open(ctx, known.unwrap_or(Connection { host, port, ..Default::default() }), None);
    }

    fn open(&mut self, ctx: &egui::Context, c: Connection, password: Option<String>) {
        if let Some(i) = self.tabs.iter().position(|t| t.conn.id == c.id) {
            self.current = Some(i);
            return;
        }
        self.store.put_first(c.clone());
        self.save();
        let ctx2 = ctx.clone();
        let session = Session::start(
            Config {
                host: c.host.clone(),
                port: c.port,
                password: password.or_else(|| c.password.as_deref().and_then(unprotect)),
                quality: c.quality.jpeg(),
                view_only: c.view_only,
                auto_reconnect: c.auto_reconnect,
                policy: Policy::default(),
            },
            move || ctx2.request_repaint(),
        );
        self.tabs.push(Tab::new(c, session));
        self.current = Some(self.tabs.len() - 1);
    }

    fn save(&mut self) {
        if let Err(e) = self.store.save() {
            self.notice = Some(e);
        }
    }

    fn close(&mut self, ctx: &egui::Context, i: usize) {
        let mut t = self.tabs.remove(i);
        t.release_buttons();
        t.save_thumbnail(&self.store);
        self.home.forget_thumbnail(&t.conn.id);
        self.current = match self.current {
            Some(c) if c > i => Some(c - 1),
            Some(c) if c == i => None,
            c => c,
        };
        if self.current.is_none() {
            self.set_fullscreen(ctx, false);
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        if self.fullscreen != on {
            self.fullscreen = on;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
        }
    }

    fn keyboard_target(&self) -> Option<usize> {
        self.current.filter(|&i| self.tabs[i].takes_input())
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let mut close = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if tool(ui, ico::HOME, "Inicio", self.current.is_none()).clicked() {
                self.current = None;
            }
            // Con muchas pestañas se estrechan antes que salirse de la ventana.
            let n = self.tabs.len() as f32;
            let width = ((ui.available_width() - 40.0) / n.max(1.0) - 4.0).clamp(60.0, 220.0);
            for i in 0..self.tabs.len() {
                let t = &self.tabs[i];
                let (sel, x) = tab_button(ui, &t.conn.title(), t.color(), self.current == Some(i), width);
                if sel {
                    self.current = Some(i);
                }
                if x {
                    close = Some(i);
                }
            }
            if !self.tabs.is_empty() && tool(ui, ico::PLUS, "Otra conexión", false).clicked() {
                self.current = None;
            }
        });
        if let Some(i) = close {
            self.close(ui.ctx(), i);
        }
    }

    fn key(&mut self, i: usize, down: bool, sym: u32) {
        if matches!(sym, sym::CTRL_L | sym::CTRL_R) {
            self.ctrl = down;
        }
        let letter = char::from_u32(sym).map(|c| c.to_ascii_lowercase());
        if letter == Some('v') {
            if self.hold_v {
                self.hold_v = down;
                return;
            }
            if down && self.ctrl && self.paste(i) {
                self.hold_v = true;
                return;
            }
        }
        if down && self.ctrl && matches!(letter, Some('c' | 'x')) {
            self.clipboard.copied_remotely();
        }
        // Mientras se averigua la carpeta activa, teclear estorbaría.
        if !(down && self.tabs[i].pasting()) {
            self.tabs[i].key(down, sym);
        }
    }

    /// Ctrl+V en el equipo remoto. `true` si eran archivos y ya van de camino.
    fn paste(&mut self, i: usize) -> bool {
        let t = &mut self.tabs[i];
        if !t.conn.clipboard {
            return false;
        }
        let (files, text) = self.clipboard.files_to_paste();
        if let Some(text) = text {
            t.session.cut_text(text);
        }
        if files.is_empty() {
            return false;
        }
        if !t.can_send_files() {
            t.toasts.error("Este servidor VNC no permite pegar archivos. Se puede con TightVNC y UltraVNC para Windows.");
            return false;
        }
        t.paste_files(files);
        true
    }

    fn asked(&mut self, i: usize, ask: Ask, _frame: &eframe::Frame) {
        let t = &mut self.tabs[i];
        if ask == Ask::Paste {
            let files = self.clipboard.files();
            if files.is_empty() {
                t.toasts.error("No hay archivos copiados en este equipo");
            } else {
                t.upload_files(files);
            }
        }
        #[cfg(windows)]
        if ask != Ask::Paste {
            let (tx, id, to) = (self.picked.0.clone(), t.conn.id.clone(), t.target_folder());
            let dialog = rfd::FileDialog::new().set_parent(_frame);
            // En otro hilo: la imagen remota sigue viva con el cuadro abierto.
            std::thread::spawn(move || {
                let picked = match ask {
                    Ask::Paste => None,
                    Ask::PickFiles => dialog.pick_files().map(|f| Picked::Upload(f, to)),
                    Ask::PickFolder => dialog.pick_folders().map(|f| Picked::Upload(f, to)),
                    Ask::DownloadTo(items) => dialog.pick_folder().map(|d| Picked::Download(items, d)),
                };
                if let Some(p) = picked {
                    let _ = tx.send((id, p));
                }
            });
        }
    }

    /// Archivos arrastrados sobre la ventana.
    fn drops(&mut self, ctx: &egui::Context, i: usize) {
        let t = &mut self.tabs[i];
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect());
        let ok = t.can_send_files();
        if !dropped.is_empty() {
            if ok {
                t.upload_files(dropped);
            } else {
                t.toasts.error("Ahora no se pueden enviar archivos a este equipo");
            }
        } else if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let text = if ok {
                format!("Suelta para copiar {}", files::destination(t.target_folder().as_deref()))
            } else {
                "Este equipo no admite archivos ahora mismo".into()
            };
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("soltar")));
            let r = ctx.content_rect();
            p.rect_filled(r, 0.0, Color32::from_black_alpha(170));
            let color = if ok { ACCENT } else { MUTED };
            p.text(r.center() - Vec2::new(0.0, 26.0), egui::Align2::CENTER_CENTER, ico::UPLOAD, icon_font(44.0), color);
            p.text(r.center() + Vec2::new(0.0, 20.0), egui::Align2::CENTER_CENTER, text, bold(17.0), Color32::WHITE);
        }
    }
}

/// Devuelve (elegida, cerrar).
fn tab_button(ui: &mut egui::Ui, text: &str, dot: Color32, on: bool, width: f32) -> (bool, bool) {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(width, 32.0), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, text));
    let cross = egui::Rect::from_center_size(rect.right_center() - Vec2::new(17.0, 0.0), Vec2::splat(22.0));
    let over_cross = r.hover_pos().is_some_and(|p| cross.contains(p));
    let p = ui.painter();
    if on || r.hovered() {
        p.rect_filled(rect, 9.0, if on { CARD } else { PANEL });
    }
    p.circle_filled(rect.left_center() + Vec2::new(14.0, 0.0), 4.0, dot);
    let color = if on { Color32::WHITE } else { MUTED };
    let g = line(p, text, egui::FontId::proportional(13.5), color, width - 58.0);
    p.galley(egui::pos2(rect.min.x + 26.0, rect.center().y - g.size().y / 2.0), g, color);
    if over_cross {
        p.rect_filled(cross, 6.0, HOVER);
    }
    let c = if over_cross { Color32::WHITE } else { MUTED };
    p.text(cross.center(), egui::Align2::CENTER_CENTER, ico::CLOSE, icon_font(13.0), c);
    let on_cross = r.interact_pointer_pos().is_some_and(|p| cross.contains(p));
    let close = r.middle_clicked() || (r.clicked() && on_cross);
    let r = r.on_hover_text(if over_cross { "Desconectar" } else { text });
    (r.clicked() && !close, close)
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        let Some(i) = self.keyboard_target() else { return };
        if !self.by_events {
            self.by_events = fallback::missed_by_hook(&raw.events, self.tabs[i].conn.grab_keys);
        }
        if self.by_events {
            self.pending_keys.extend(self.keyboard.take(&mut raw.events));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let focused = ctx.input(|i| i.focused);
        let before = self.keyboard_target();

        // Teclado: se reparte antes de dibujar, con la pestaña que lo recibió.
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut keys = std::mem::take(&mut self.pending_keys);
        #[cfg(windows)]
        {
            let hooked: Vec<_> = self.keys.try_iter().collect();
            if !hooked.is_empty() && self.by_events {
                self.by_events = false;
                keys.extend(self.keyboard.release_all());
            }
            keys.extend(hooked);
        }
        for k in keys {
            match k {
                KeyEvent::ToggleFullscreen => self.set_fullscreen(&ctx, !self.fullscreen),
                KeyEvent::Key { down, sym } => {
                    if let Some(i) = self.current {
                        self.key(i, down, sym);
                    }
                }
            }
        }

        if !self.fullscreen {
            egui::Panel::top("tabs")
                .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin {
                    left: 8,
                    right: 8,
                    top: 6,
                    bottom: 6,
                }))
                .show_separator_line(false)
                .show(ui, |ui| self.tab_bar(ui));
        }
        if let Some(n) = self.notice.clone() {
            egui::Panel::top("aviso").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(AMBER, n);
                    if ui.button("Entendido").clicked() {
                        self.notice = None;
                    }
                })
            });
        }

        if let Ok(n) = self.updates.1.try_recv() {
            self.news = n;
        }
        if let News::Installed(p) = &self.news {
            match std::process::Command::new(p).spawn() {
                Ok(_) => ctx.send_viewport_cmd(ViewportCommand::Close),
                Err(e) => self.notice = Some(format!("Versión nueva instalada. Ábrela de nuevo: {e}")),
            }
            self.news = News::None;
        }
        while let Ok((id, r)) = self.saved.1.try_recv() {
            let Some(t) = self.tabs.iter_mut().find(|t| t.conn.id == id) else { continue };
            match r {
                Ok(p) => t.toasts.info(format!("Captura copiada y guardada en {}", p.display())),
                Err(e) => t.toasts.error(e),
            }
        }

        match self.current {
            None => {
                egui::Panel::bottom("version")
                    .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(28, 8)))
                    .show_separator_line(false)
                    .show(ui, |ui| self.version_bar(ui));
                if let Some(a) = self.home.show(ui, &mut self.store) {
                    match a {
                        home::Action::Connect(host, port) => self.connect_to(&ctx, host, port),
                        home::Action::Open(c, pw) => self.open(&ctx, *c, pw),
                        home::Action::Changed => self.save(),
                        home::Action::Wake(c) => {
                            self.open(&ctx, *c, None);
                            if let Some(t) = self.current.and_then(|i| self.tabs.get_mut(i)) {
                                t.wake();
                            }
                        }
                    }
                }
            }
            Some(i) => {
                let r = self.tabs[i].show(ui, self.fullscreen);
                if r.changed {
                    let c = self.tabs[i].conn.clone();
                    if let Some(s) = self.store.get_mut(&c.id) {
                        *s = c;
                    }
                    self.save();
                }
                if r.toggle_fullscreen {
                    self.set_fullscreen(&ctx, !self.fullscreen);
                }
                if !r.copied.is_empty() {
                    let ok = self.clipboard.set_files(r.copied);
                    let t = &mut self.tabs[i].toasts;
                    if ok {
                        t.info("Copiado. Ya puedes pegarlo en este equipo con Ctrl+V.");
                    } else {
                        t.error("No se pudo usar el portapapeles de este equipo");
                    }
                }
                if let Some(s) = r.shot {
                    self.clipboard.set_image(&s);
                    let t = &self.tabs[i].conn;
                    let (tx, id, title, ctx) = (self.saved.0.clone(), t.id.clone(), t.title(), ctx.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send((id, s.save(&title)));
                        ctx.request_repaint();
                    });
                }
                if let Some(a) = r.ask {
                    self.asked(i, a, frame);
                }
                self.drops(&ctx, i);
                if r.close {
                    self.close(&ctx, i);
                }
            }
        }

        // Pestaña cambiada o sesión caída: que no queden teclas pulsadas.
        let target = self.keyboard_target().filter(|_| focused);
        if let Some(b) = before
            && target != Some(b)
        {
            #[cfg_attr(not(windows), allow(unused_mut))]
            let mut ups = self.keyboard.release_all();
            #[cfg(windows)]
            ups.extend(crate::input::windows::release());
            // Tras cerrar una pestaña el índice puede ser de otra; soltar
            // teclas de más es inofensivo.
            if let Some(t) = self.tabs.get_mut(b) {
                for k in ups {
                    if let KeyEvent::Key { sym, .. } = k {
                        t.key(false, sym);
                    }
                }
                if self.current != Some(b) || !focused {
                    t.release_buttons();
                }
            }
        }
        #[cfg(windows)]
        crate::input::windows::update(
            target.is_some(),
            target.is_none_or(|i| self.tabs[i].conn.grab_keys),
        );

        if target.is_none() {
            (self.ctrl, self.hold_v) = (false, false);
        }
        while let Ok((id, p)) = self.picked.1.try_recv() {
            let Some(t) = self.tabs.iter().find(|t| t.conn.id == id) else { continue };
            match p {
                Picked::Upload(f, to) => t.session.files.upload(f, to),
                Picked::Download(items, d) => {
                    t.session.files.download(items, crate::files::Dest::Folder(d))
                }
            }
        }

        for i in 0..self.tabs.len() {
            let t = &mut self.tabs[i];
            if let Some(text) = t.take_clipboard(&ctx)
                && t.conn.clipboard
            {
                self.clipboard.set(text);
            }
        }
        if let Some(i) = target {
            if self.tabs[i].conn.clipboard
                && let Some(text) = self.clipboard.poll()
            {
                self.tabs[i].session.cut_text(text);
            }
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        for t in &mut self.tabs {
            t.release_buttons();
            t.stop_recording();
            t.save_thumbnail(&self.store);
        }
    }
}
