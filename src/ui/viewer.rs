//! Una sesión en pantalla: imagen, ratón, barra de herramientas y avisos.
use super::files::{Ask, Panel};
use super::theme::*;
use super::view::{Screens, Source, scale, step};
use crate::active_folder::{self, Probe};
use crate::capture::{CAN_RECORD, Recorder, Shot};
use crate::files::Event;
use crate::input::sym;
use crate::lan;
use crate::rfb::Rect as Area;
use crate::rfb::conn::Out;
use crate::session::{Session, State};
use crate::store::{CAN_SAVE_PASSWORDS, Connection, Quality, Screen, Store, Zoom, protect};
use eframe::egui::{self, Color32, ColorImage, Pos2, RichText, Sense, TextureOptions, Vec2};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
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
    /// Zoom anterior, para volver a él con el botón de ajustar.
    last_zoom: Zoom,
    /// Escala actual, y desplazamiento cuando la imagen no cabe.
    scale: f32,
    offset: Vec2,
    scroll_to: Option<Vec2>,
    /// Marcando una zona con el ratón; dentro, la primera esquina.
    marking: Option<Option<(f32, f32)>>,
    /// Conexión a la que ya se pidió el monitor elegido (UltraVNC).
    monitor_for: Option<Instant>,
    pub panel_open: bool,
    panel: Panel,
    /// El teclado es del panel de archivos y no del equipo remoto.
    panel_focus: bool,
    files_for: Option<Instant>,
    pub toasts: Toasts,
    /// Pegado en curso: se está averiguando la carpeta activa.
    probe: Option<(Probe, Vec<PathBuf>)>,
    /// Hasta cuándo descartar textos remotos que son ecos de la averiguación.
    hush: Option<Instant>,
    /// Archivos sin carpeta activa: se pregunta dónde van.
    homeless: Vec<PathBuf>,
    /// Teclado y ratón del equipo remoto bloqueados, y para qué conexión y
    /// cuándo se pidió.
    block: bool,
    block_for: Option<(Instant, Instant)>,
    recorder: Option<Recorder>,
    /// Dirección física que se está averiguando, para poder encenderlo.
    mac: Option<Receiver<Option<[u8; 6]>>>,
    mac_for: Option<Instant>,
}

#[derive(Default)]
pub struct Response {
    pub changed: bool,
    pub toggle_fullscreen: bool,
    pub close: bool,
    pub ask: Option<Ask>,
    /// Archivos ya bajados que hay que poner en el portapapeles.
    pub copied: Vec<PathBuf>,
    pub shot: Option<Shot>,
}

const UV: egui::Rect = egui::Rect { min: Pos2::new(0.0, 0.0), max: Pos2::new(1.0, 1.0) };
const FULL_AREA: Area = Area { x: 0, y: 0, w: 0, h: 0 };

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
            last_zoom: Zoom::Percent(100),
            scale: 1.0,
            offset: Vec2::ZERO,
            scroll_to: None,
            marking: None,
            monitor_for: None,
            panel_open: false,
            panel: Panel::default(),
            panel_focus: false,
            files_for: None,
            toasts: Toasts::default(),
            probe: None,
            hush: None,
            homeless: vec![],
            block: false,
            block_for: None,
            recorder: None,
            mac: None,
            mac_for: None,
        }
    }

    pub fn color(&self) -> Color32 {
        match self.session.state() {
            State::Connected { .. } => GREEN,
            State::Down { .. } | State::Closed => RED,
            _ => AMBER,
        }
    }

    /// El ratón maneja el equipo remoto.
    fn controls(&self) -> bool {
        !self.conn.view_only
            && !self.popup_open
            && self.marking.is_none()
            && self.session.is_connected()
    }

    /// Y el teclado también.
    pub fn takes_input(&self) -> bool {
        self.controls() && !(self.panel_open && self.panel_focus)
    }

    pub fn can_send_files(&self) -> bool {
        !self.conn.view_only && self.session.is_connected() && self.session.caps().files().is_some()
    }

    /// Carpeta donde cae lo que se pega o se arrastra; `None` es el escritorio.
    pub fn target_folder(&self) -> Option<String> {
        let path = self.session.files.status().path;
        (self.panel_open && !path.is_empty() && path != "/").then_some(path)
    }

    /// Ctrl+V en la pantalla remota: van a la carpeta que esté delante allí.
    pub fn paste_files(&mut self, files: Vec<PathBuf>) {
        if self.probe.is_none() {
            self.probe = Some((Probe::start(&self.session), files));
        }
    }

    pub fn pasting(&self) -> bool {
        self.probe.is_some()
    }

    /// Texto copiado en el equipo remoto, salvo el de la averiguación.
    pub fn take_clipboard(&mut self, ctx: &egui::Context) -> Option<String> {
        let text = self.session.take_clipboard();
        let Some((probe, _)) = &mut self.probe else {
            return text.filter(|_| self.hush.is_none_or(|t| Instant::now() > t));
        };
        ctx.request_repaint_after(active_folder::TICK);
        let folder = probe.poll(&self.session, text)?;
        let files = self.probe.take()?.1;
        self.hush = Some(Instant::now() + Duration::from_secs(1));
        match folder {
            Some(to) => self.upload_to(files, Some(to)),
            None if self.session.is_connected() => self.homeless = files,
            None => {}
        }
        None
    }

    pub fn upload_files(&mut self, files: Vec<PathBuf>) {
        let to = self.target_folder();
        self.upload_to(files, to);
    }

    fn upload_to(&mut self, files: Vec<PathBuf>, to: Option<String>) {
        let n = files.len();
        let what = if n == 1 { "1 elemento".into() } else { format!("{n} elementos") };
        self.toasts.info(format!("Copiando {what} {}", super::files::destination(to.as_deref())));
        self.session.files.upload(files, to);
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
        self.popup_open = false;
        let screens = {
            let monitors = self.session.caps().monitors;
            Screens::new(&self.session.framebuffer().lock().unwrap(), monitors, self.conn.split)
        };
        self.sync_connection(&screens);
        if let Some(Ok(mac)) = self.mac.as_ref().map(|r| r.try_recv()) {
            self.mac = None;
            if mac.is_some() && self.conn.mac.is_none() {
                self.conn.mac = mac.map(lan::show_mac);
                out.changed = true;
            }
        }
        if self.recorder.as_ref().is_some_and(|r| r.failed()) {
            self.stop_recording();
        }
        if !fullscreen {
            egui::Panel::top("herramientas")
                .frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(8, 5)))
                .show_separator_line(false)
                .show(ui, |ui| self.toolbar(ui, false, &screens, &mut out));
        }
        self.upload(ui.ctx());
        if self.panel_open {
            let live = self.can_send_files();
            let r = egui::Panel::right("archivos")
                .frame(egui::Frame::new().fill(PANEL).inner_margin(12))
                .default_size(360.0)
                .size_range(300.0..=620.0)
                .show(ui, |ui| self.panel.show(ui, &self.session.files, live, self.panel_focus));
            let press = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
            if press.is_some_and(|p| r.response.rect.contains(p)) {
                self.panel_focus = true;
            }
            self.popup_open |= r.inner.modal;
            out.ask = r.inner.ask;
            if r.inner.close {
                self.panel_open = false;
            }
        }
        let area = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::from_rgb(10, 11, 14)))
            .show(ui, |ui| {
                self.screen(ui, &screens, fullscreen, &mut out);
                ui.max_rect()
            })
            .inner;
        if fullscreen {
            self.floating_bar(ui.ctx(), area, &screens, &mut out);
        }
        self.overlay(ui.ctx(), area, &mut out);
        if let Some(r) = &self.recorder {
            r.follow(self.visible(&screens), self.pos);
        }
        let st = self.session.files.status();
        self.popup_open |= super::files::conflict(ui.ctx(), &self.session.files, &st);
        if !self.panel_open {
            let at = area.center_bottom() - Vec2::new(0.0, 16.0);
            super::files::floating_progress(ui.ctx(), &self.session.files, &st, at);
        }
        self.ask_where(ui.ctx());
        for e in self.session.files.take_events() {
            match e {
                Event::Ok(t) => self.toasts.info(t),
                Event::Error(t) if t == "Cancelado" => self.toasts.info(t),
                Event::Error(t) => self.toasts.error(t),
                Event::Clipboard(p) => out.copied = p,
            }
        }
        self.toasts.show(ui.ctx(), area.max - Vec2::splat(16.0));
        out
    }

    pub fn wake(&mut self) {
        let Some(mac) = self.conn.mac.as_deref().and_then(lan::parse_mac) else { return };
        match lan::wake(mac) {
            Ok(()) => self.toasts.info("Orden de encendido enviada. Puede tardar un par de minutos en responder."),
            Err(e) => self.toasts.error(e),
        }
        self.session.retry_now();
    }

    fn wake_button(&mut self, ui: &mut egui::Ui) {
        let known = self.conn.mac.as_deref().and_then(lan::parse_mac).is_some();
        let r = ui.add_enabled(known, egui::Button::new("Encender"));
        let r = r.on_hover_text("Enviar la orden de encendido (Wake-on-LAN)").on_disabled_hover_text(
            "Todavía no se conoce la dirección MAC de este equipo. Se guarda sola al conectar \
             dentro de tu red, o puedes escribirla en «Editar».",
        );
        if r.clicked() {
            self.wake();
        }
    }

    /// Zona del escritorio que se está viendo.
    fn visible(&self, screens: &Screens) -> Area {
        let f = self.session.framebuffer().lock().unwrap();
        screens.area(self.conn.screen, f.w, f.h)
    }

    pub fn stop_recording(&mut self) {
        match self.recorder.take().map(Recorder::stop) {
            Some(Ok(p)) => self.toasts.info(format!("Vídeo guardado en {}", p.display())),
            Some(Err(e)) => self.toasts.error(e),
            None => {}
        }
    }

    fn capture_buttons(&mut self, ui: &mut egui::Ui, screens: &Screens, out: &mut Response) {
        ui.add_enabled_ui(self.tex.is_some(), |ui| {
            let hint = "Capturar la pantalla: se copia y se guarda en Imágenes\\RustVNC";
            if tool(ui, ico::CAMERA, hint, false).clicked() {
                let area = self.visible(screens);
                out.shot = Shot::take(&self.session.framebuffer().lock().unwrap(), area);
            }
            if !CAN_RECORD {
                return;
            }
            let on = self.recorder.is_some();
            let hint = if on { "Terminar la grabación" } else { "Grabar la sesión en Vídeos\\RustVNC, sin sonido" };
            if tool(ui, ico::RECORD, hint, on).clicked() {
                if on {
                    self.stop_recording();
                } else {
                    let area = self.visible(screens);
                    match Recorder::start(self.session.screen(), area, &self.conn.title()) {
                        Ok(r) => self.recorder = Some(r),
                        Err(e) => self.toasts.error(e),
                    }
                }
            }
        });
        if let Some(r) = &self.recorder {
            let s = r.seconds();
            ui.label(RichText::new(format!("{}:{:02}", s / 60, s % 60)).color(RED));
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
    }

    /// Lo que hay que repetir cada vez que se vuelve a conectar.
    fn sync_connection(&mut self, screens: &Screens) {
        let State::Connected { since } = self.session.state() else { return };
        if screens.source == Source::Switch
            && self.monitor_for != Some(since)
            && matches!(self.conn.screen, Screen::One(_))
        {
            self.request_monitor(screens);
        }
        if self.conn.mac.is_none() && self.mac_for != Some(since) {
            self.mac_for = Some(since);
            if let Some(ip) = self.session.peer() {
                let (tx, rx) = channel();
                std::thread::spawn(move || tx.send(lan::mac_of(ip)));
                self.mac = Some(rx);
            }
        }
        if self.block && self.block_for.is_none_or(|b| b.0 != since) && self.session.caps().can_block_input() {
            self.set_block(true);
        }
        // UltraVNC avisa si algo, como Ctrl+Alt+Supr, devolvió el control.
        if self.block
            && self.session.caps().local_input == Some(true)
            && self.block_for.is_some_and(|b| b.0 == since && b.1.elapsed() > Duration::from_secs(2))
        {
            self.block = false;
            self.toasts.error("El teclado y el ratón del equipo remoto ya no están bloqueados");
        }
        if self.panel_open && self.files_for != Some(since) && self.can_send_files() {
            self.files_for = Some(since);
            let path = self.session.files.status().path;
            self.session.files.open((!path.is_empty()).then_some(path));
        }
    }

    fn set_block(&mut self, on: bool) {
        self.block = on;
        if let State::Connected { since } = self.session.state() {
            self.block_for = Some((since, Instant::now()));
        }
        self.session.send(Out::BlockInput(on));
    }

    fn ask_where(&mut self, ctx: &egui::Context) {
        if self.homeless.is_empty() {
            return;
        }
        self.popup_open = true;
        let mut done = false;
        let m = modal("sin-carpeta").show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("¿Dónde lo pego?");
            ui.label(
                "No hay una carpeta del Explorador delante en el equipo remoto. \
                 Ábrela allí y vuelve a pegar, o elige aquí el destino.",
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(primary("Elegir carpeta")).clicked() {
                    self.panel_open = true;
                    self.panel_focus = true;
                    self.files_for = None;
                    self.toasts.info("Abre la carpeta en el panel y pulsa Ctrl+V");
                    done = true;
                }
                if ui.button("En el escritorio").clicked() {
                    let files = std::mem::take(&mut self.homeless);
                    self.upload_to(files, None);
                }
                done |= ui.button("Cancelar").clicked();
            });
        });
        if done || m.should_close() {
            self.homeless.clear();
        }
    }

    fn request_monitor(&mut self, screens: &Screens) {
        if let State::Connected { since } = self.session.state() {
            self.monitor_for = Some(since);
        }
        let index = match self.conn.screen {
            Screen::One(i) => Some(i),
            _ => None,
        };
        self.session.send(Out::Monitor { index, count: screens.count as u8 });
    }

    fn choose(&mut self, screen: Screen, screens: &Screens, out: &mut Response) {
        self.conn.screen = screen;
        self.scroll_to = Some(Vec2::ZERO);
        out.changed = true;
        if screens.source == Source::Switch && !matches!(screen, Screen::Zone(..)) {
            self.request_monitor(screens);
        }
    }

    fn set_zoom(&mut self, z: Zoom, out: &mut Response) {
        if self.conn.zoom != Zoom::Fit {
            self.last_zoom = self.conn.zoom;
        }
        self.conn.zoom = z;
        out.changed = true;
    }

    fn floating_bar(
        &mut self,
        ctx: &egui::Context,
        screen: egui::Rect,
        screens: &Screens,
        out: &mut Response,
    ) {
        let id = egui::Id::unique("barra-flotante");
        let open: bool = ctx.data(|d| d.get_temp(id)).unwrap_or(false);
        let mouse = ctx.input(|i| i.pointer.latest_pos());
        let wanted = match mouse {
            Some(p) if open => p.y < screen.min.y + 64.0,
            // Zona estrecha y centrada, para no estorbar al usar el borde remoto.
            Some(p) => p.y <= screen.min.y + 1.0 && (p.x - screen.center().x).abs() < 200.0,
            None => false,
        };
        let show = (wanted && self.buttons == 0) || self.popup_open;
        ctx.data_mut(|d| d.insert_temp(id, show));
        if show {
            egui::Area::new(id)
                .pivot(egui::Align2::CENTER_TOP)
                .fixed_pos(screen.center_top() + Vec2::new(0.0, 6.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    let line = egui::Stroke::new(1.0, BORDER);
                    let frame = egui::Frame::new().fill(PANEL).stroke(line).corner_radius(12);
                    frame.inner_margin(6).show(ui, |ui| {
                        self.toolbar(ui, true, screens, out);
                    });
                });
        } else if mouse.is_none() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, fullscreen: bool, screens: &Screens, out: &mut Response) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let live = self.session.is_connected();
            self.screen_picker(ui, screens, out);
            separator(ui);
            self.zoom_buttons(ui, out);
            separator(ui);

            let caps = self.session.caps().files().is_some();
            let hint = match (caps, self.conn.view_only) {
                (_, true) => "Archivos: no disponible en modo «solo ver»",
                (true, _) => "Archivos del equipo remoto",
                _ => "Este servidor VNC no permite transferir archivos. \
                      Se puede con TightVNC y UltraVNC para Windows.",
            };
            ui.add_enabled_ui(self.panel_open || self.can_send_files(), |ui| {
                if tool(ui, ico::FOLDER_OPEN, hint, self.panel_open).clicked() {
                    self.panel_open = !self.panel_open;
                    // Se sigue escribiendo en el remoto hasta pulsar en el panel.
                    self.panel_focus = false;
                    self.files_for = None;
                }
            });
            let keys = ui.add_enabled_ui(live && !self.conn.view_only, |ui| {
                tool(ui, ico::KEYBOARD, "Enviar teclas especiales", false)
            });
            self.popup_open |= menu(&keys.inner, false, |ui| {
                let (c, a) = (sym::CTRL_L, sym::ALT_L);
                for (name, k) in [
                    ("Ctrl+Alt+Supr", &[c, a, sym::DELETE][..]),
                    ("Ctrl+Mayús+Esc", &[c, sym::SHIFT_L, sym::ESCAPE]),
                    ("Alt+Tab", &[a, sym::TAB]),
                    ("Alt+F4", &[a, sym::F1 + 3]),
                    ("Tecla Windows", &[sym::SUPER_L]),
                ] {
                    if item(ui, ico::KEYBOARD, name).clicked() {
                        self.chord(k);
                    }
                }
            });
            let can_block = live && !self.conn.view_only && self.session.caps().can_block_input();
            let hint = match (self.block, self.session.caps().can_block_input()) {
                (true, _) => "Devolver el teclado y el ratón a quien esté ante el equipo remoto",
                (_, true) => {
                    "Bloquear el teclado y el ratón de quien esté ante el equipo remoto. \
                     Según su configuración, UltraVNC también puede apagarle la pantalla."
                }
                _ => {
                    "Este servidor no deja bloquear el teclado y el ratón remotos desde el visor. \
                     En TightVNC se activa en el propio equipo: configuración del servidor, \
                     «No local input during client sessions»."
                }
            };
            ui.add_enabled_ui(can_block, |ui| {
                if tool(ui, ico::LOCK, hint, self.block).clicked() {
                    self.set_block(!self.block);
                }
            });
            let gear = tool(ui, ico::GEAR, "Opciones de esta conexión", false);
            self.popup_open |= menu(&gear, true, |ui| self.options(ui, out));
            self.capture_buttons(ui, screens, out);

            let fs = |ui: &mut egui::Ui, out: &mut Response| {
                let (i, t) = if fullscreen {
                    (ico::SHRINK, "Salir de pantalla completa (Ctrl+Alt+Mayús+F)")
                } else {
                    (ico::EXPAND, "Pantalla completa (Ctrl+Alt+Mayús+F)")
                };
                out.toggle_fullscreen |= tool(ui, i, t, false).clicked();
            };
            if fullscreen {
                separator(ui);
                fs(ui, out);
                out.close |= tool(ui, ico::POWER, "Desconectar", false).clicked();
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                fs(ui, out);
                if live {
                    let (w, h) = {
                        let f = self.session.framebuffer().lock().unwrap();
                        (f.w, f.h)
                    };
                    let t = format!("{}  ·  {w}×{h}", self.session.remote_name());
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(t).size(12.5).color(MUTED)).truncate());
                }
            });
        });
    }

    fn options(&mut self, ui: &mut egui::Ui, out: &mut Response) {
        ui.set_width(310.0);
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
        section(ui, "Calidad de imagen");
        for q in Quality::ALL {
            view |= ui.radio_value(&mut c.quality, q, q.label()).changed();
        }
        if view {
            if c.view_only {
                self.panel_open = false;
            }
            self.session.set_view(c.quality.jpeg(), c.view_only);
            out.changed = true;
        }
    }

    fn screen_picker(&mut self, ui: &mut egui::Ui, screens: &Screens, out: &mut Response) {
        let now = self.conn.screen;
        let many = screens.count > 1;
        if many && screens.count <= 6 {
            egui::Frame::new().fill(BG).corner_radius(9).inner_margin(2).show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for i in 0..screens.count as u8 {
                    let r = pill(ui, &(i + 1).to_string(), now == Screen::One(i));
                    if r.on_hover_text(format!("Ver solo la pantalla {}", i + 1)).clicked() {
                        self.choose(Screen::One(i), screens, out);
                    }
                }
                let r = pill(ui, "Todas", now == Screen::All);
                if r.on_hover_text("Ver todas las pantallas").clicked() {
                    self.choose(Screen::All, screens, out);
                }
            });
        }
        let zone = matches!(now, Screen::Zone(..));
        let lit = zone || (!many && self.marking.is_some());
        let r = tool(ui, ico::MONITOR, "Elegir qué parte de la pantalla se ve", lit);
        let mut pick = None;
        let mut split = None;
        let open = menu(&r, false, |ui| {
            section(ui, "Ver");
            if entry(ui, ico::MONITOR, "Todo el escritorio", now == Screen::All).clicked() {
                pick = Some(Screen::All);
            }
            if many {
                for i in 0..screens.count as u8 {
                    let on = now == Screen::One(i);
                    if entry(ui, ico::MONITOR, &format!("Pantalla {}", i + 1), on).clicked() {
                        pick = Some(Screen::One(i));
                    }
                }
            }
            if entry(ui, ico::CROP, "Marcar una zona…", zone).clicked() {
                self.marking = Some(None);
                self.release_buttons();
            }
            ui.separator();
            section(ui, "Pantallas del equipo remoto");
            for (name, s) in [
                ("Detectar", None),
                ("Una sola", Some((1, 1))),
                ("2, una al lado de otra", Some((2, 1))),
                ("3, una al lado de otra", Some((3, 1))),
                ("2, una encima de otra", Some((1, 2))),
                ("4, en dos filas", Some((2, 2))),
            ] {
                let on = self.conn.split == s;
                if entry(ui, if on { ico::DONE } else { "" }, name, on).clicked() {
                    split = Some(s);
                }
            }
        });
        self.popup_open |= open;
        if let Some(s) = pick {
            self.choose(s, screens, out);
        }
        if let Some(s) = split {
            // La imagen recortada por el servidor no se puede dividir.
            if screens.source == Source::Switch && now != Screen::All {
                self.choose(Screen::All, screens, out);
            }
            self.conn.split = s;
            self.conn.screen = Screen::All;
            out.changed = true;
        }
    }

    fn zoom_buttons(&mut self, ui: &mut egui::Ui, out: &mut Response) {
        let fit = self.conn.zoom == Zoom::Fit;
        if tool(ui, ico::ZOOM_OUT, "Alejar", false).clicked() {
            self.set_zoom(step(self.scale, false), out);
        }
        let text = format!("{:.0} %", self.scale * 100.0);
        let b = egui::Button::new(RichText::new(text).size(13.0)).frame(false);
        let r = ui.add_sized([52.0, 30.0], b).on_hover_text("Elegir el zoom");
        self.popup_open |= menu(&r, false, |ui| {
            for (name, z) in [("Ajustar a la ventana", Zoom::Fit), ("Ajustar al ancho", Zoom::Width)] {
                if entry(ui, ico::FIT, name, self.conn.zoom == z).clicked() {
                    self.set_zoom(z, out);
                }
            }
            ui.separator();
            for p in [50, 75, 100, 125, 150, 200] {
                let z = Zoom::Percent(p);
                let name = if p == 100 { "100 % (tamaño real)".into() } else { format!("{p} %") };
                if entry(ui, ico::ZOOM_IN, &name, self.conn.zoom == z).clicked() {
                    self.set_zoom(z, out);
                }
            }
        });
        if tool(ui, ico::ZOOM_IN, "Acercar", false).clicked() {
            self.set_zoom(step(self.scale, true), out);
        }
        let hint = if fit { "Quitar el ajuste a la ventana" } else { "Ajustar a la ventana" };
        if tool(ui, ico::FIT, hint, fit).clicked() {
            self.set_zoom(if fit { self.last_zoom } else { Zoom::Fit }, out);
        }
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

    fn screen(&mut self, ui: &mut egui::Ui, screens: &Screens, fullscreen: bool, out: &mut Response) {
        let Some(tex) = &self.tex else { return };
        let (id, px) = (tex.id(), tex.resolution_vec2());
        // Para marcar una zona hay que ver el escritorio entero.
        let (area, zoom) = if self.marking.is_some() {
            (Area { w: px.x as usize, h: px.y as usize, ..FULL_AREA }, Zoom::Fit)
        } else {
            (screens.area(self.conn.screen, px.x as usize, px.y as usize), self.conn.zoom)
        };
        let size = Vec2::new(area.w as f32, area.h as f32);
        let ppp = ui.ctx().pixels_per_point();
        let bars = &mut ui.spacing_mut().scroll;
        *bars = egui::style::ScrollStyle::solid();
        // La imagen se ve tal cual, sin sombras en los bordes.
        bars.fade.strength = 0.0;
        let room = ui.available_size();
        let before = self.scale;
        self.scale = scale(zoom, (size.x, size.y), (room.x * ppp, room.y * ppp));
        if zoom == Zoom::Width && size.y * self.scale > room.y * ppp {
            // Deja sitio a la barra vertical, que si no taparía el borde.
            let bar = ui.spacing().scroll.allocated_width();
            self.scale = scale(zoom, (size.x, size.y), ((room.x - bar) * ppp, room.y * ppp));
        }
        let k = self.scale / ppp;
        let shown = size * k;
        let whole = shown.x <= room.x + 0.5 && shown.y <= room.y + 0.5;
        if whole {
            self.offset = Vec2::ZERO;
            self.scroll_to = None;
            let r = egui::Rect::from_center_size(ui.max_rect().center(), shown);
            self.canvas(ui, r, id, k, area, out);
            return;
        }
        if before != self.scale && self.scroll_to.is_none() {
            // Al cambiar el zoom, el centro de lo que se veía sigue en el centro.
            let center = (self.offset + room / 2.0) / (before / ppp).max(0.001);
            self.scroll_to = Some(center * k - room / 2.0);
        }
        if fullscreen && self.buttons == 0 && !self.popup_open {
            self.pan_at_edges(ui, shown, room);
        }
        let mut scroll = egui::ScrollArea::both()
            .id_salt("lienzo")
            .auto_shrink(false)
            .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR);
        if let Some(o) = self.scroll_to.take() {
            scroll = scroll.scroll_offset(o.clamp(Vec2::ZERO, (shown - room).max(Vec2::ZERO)));
        }
        let r = scroll.show(ui, |ui| {
            let (r, _) = ui.allocate_exact_size(shown.max(ui.available_size()), Sense::hover());
            self.canvas(ui, egui::Rect::from_center_size(r.center(), shown), id, k, area, out);
        });
        self.offset = r.state.clamped_offset();
    }

    /// A pantalla completa la imagen se desliza al acercar el ratón al borde.
    fn pan_at_edges(&mut self, ui: &egui::Ui, shown: Vec2, room: Vec2) {
        const EDGE: f32 = 28.0;
        let r = ui.max_rect();
        let Some(p) = ui.input(|i| i.pointer.latest_pos()).filter(|p| r.contains(*p)) else { return };
        let pull = |p: f32, a: f32, b: f32| {
            if p < a + EDGE {
                (p - a - EDGE) / EDGE
            } else if p > b - EDGE {
                (p - b + EDGE) / EDGE
            } else {
                0.0
            }
        };
        let v = Vec2::new(pull(p.x, r.min.x, r.max.x), pull(p.y, r.min.y, r.max.y));
        let dt = ui.input(|i| i.stable_dt).min(0.05);
        let to = (self.offset + v * 1400.0 * dt).clamp(Vec2::ZERO, (shown - room).max(Vec2::ZERO));
        if (to - self.offset).length() > 0.1 {
            self.scroll_to = Some(to);
            ui.ctx().request_repaint();
        }
    }

    fn canvas(
        &mut self,
        ui: &mut egui::Ui,
        r: egui::Rect,
        tex: egui::TextureId,
        k: f32,
        area: Area,
        out: &mut Response,
    ) {
        let ppp = ui.ctx().pixels_per_point();
        let r = egui::Rect::from_min_size(
            Pos2::new((r.min.x * ppp).round() / ppp, (r.min.y * ppp).round() / ppp),
            r.size(),
        );
        let total = self.tex.as_ref().map_or(Vec2::ONE, |t| t.resolution_vec2());
        let min = Vec2::new(area.x as f32, area.y as f32);
        let uv = egui::Rect::from_min_size(
            (min / total).to_pos2(),
            Vec2::new(area.w as f32, area.h as f32) / total,
        );
        ui.painter().image(tex, r, uv, Color32::WHITE);
        let resp = ui.interact(r, ui.scope_id().with("lienzo"), Sense::click_and_drag());
        if self.marking.is_some() {
            self.mark_zone(ui, r, k, &resp, out);
            return;
        }
        if !self.controls() {
            self.buttons = 0;
            return;
        }
        let over = resp.contains_pointer();
        if over && ui.input(|i| i.pointer.any_pressed()) {
            self.panel_focus = false;
            ui.ctx().memory_mut(|m| m.stop_text_input());
        }
        self.mouse(ui, r, k, area, over);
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

    fn mark_zone(
        &mut self,
        ui: &mut egui::Ui,
        r: egui::Rect,
        k: f32,
        resp: &egui::Response,
        out: &mut Response,
    ) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        let mouse = ui.input(|i| i.pointer.latest_pos()).map(|p| r.clamp(p));
        if resp.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            let v = (r.clamp(p) - r.min) / k;
            self.marking = Some(Some((v.x, v.y)));
        }
        let start = self.marking.flatten().map(|(x, y)| r.min + Vec2::new(x, y) * k);
        let p = ui.painter();
        let veil = Color32::from_black_alpha(120);
        if let (Some(a), Some(b)) = (start, mouse) {
            let z = egui::Rect::from_two_pos(a, b);
            for part in [
                egui::Rect::from_min_max(r.min, Pos2::new(r.max.x, z.min.y)),
                egui::Rect::from_min_max(Pos2::new(r.min.x, z.max.y), r.max),
                egui::Rect::from_min_max(Pos2::new(r.min.x, z.min.y), Pos2::new(z.min.x, z.max.y)),
                egui::Rect::from_min_max(Pos2::new(z.max.x, z.min.y), Pos2::new(r.max.x, z.max.y)),
            ] {
                p.rect_filled(part, 0.0, veil);
            }
            p.rect_stroke(z, 0.0, egui::Stroke::new(2.0, ACCENT), egui::StrokeKind::Outside);
            if resp.drag_stopped() {
                let v = |p: Pos2| ((p - r.min) / k).round();
                let (a, s) = (v(z.min), v(z.max) - v(z.min));
                if s.x >= 32.0 && s.y >= 32.0 {
                    self.conn.screen = Screen::Zone(a.x as u16, a.y as u16, s.x as u16, s.y as u16);
                    out.changed = true;
                    self.marking = None;
                } else {
                    self.marking = Some(None);
                }
            }
        } else {
            p.rect_filled(r, 0.0, veil);
            let g = p.layout_no_wrap(
                "Arrastra para marcar la zona que quieres ver. Esc para cancelar.".into(),
                bold(15.0),
                Color32::WHITE,
            );
            let at = egui::Rect::from_center_size(r.center(), g.size());
            p.rect_filled(at.expand2(Vec2::new(18.0, 12.0)), 10.0, PANEL);
            p.galley(at.min, g, Color32::WHITE);
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.marking = None;
        }
    }

    fn mouse(&mut self, ui: &egui::Ui, r: egui::Rect, k: f32, area: Area, over: bool) {
        let axis = |v: f32, min: usize, len: usize| {
            (min + (v.max(0.0) as usize).min(len - 1)).min(u16::MAX.into()) as u16
        };
        let to_remote = |p: Pos2| {
            let v = (p - r.min) / k;
            (axis(v.x, area.x, area.w), axis(v.y, area.y, area.h))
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
                    .fill(PANEL)
                    .stroke(egui::Stroke::new(1.0, BORDER))
                    .corner_radius(16)
                    .inner_margin(24)
                    .show(ui, |ui| {
                        ui.set_width(360.0);
                        self.card(ui, state, out);
                    });
            });
    }

    fn card(&mut self, ui: &mut egui::Ui, state: State, out: &mut Response) {
        let title = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).font(bold(19.0)));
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
                    self.wake_button(ui);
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
                text_menu(&r, true);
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
                    self.wake_button(ui);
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

/// Número de pantalla en el selector.
fn pill(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let color = if on { Color32::WHITE } else { MUTED };
    let t = RichText::new(text).font(bold(13.0)).color(color);
    let b = egui::Button::new(t).fill(if on { ACCENT } else { Color32::TRANSPARENT });
    ui.add(b.stroke(egui::Stroke::NONE).corner_radius(7).min_size(Vec2::new(30.0, 28.0)))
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
