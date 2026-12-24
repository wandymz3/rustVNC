//! Ventana principal: pestaña de inicio más una por sesión.
mod home;
mod viewer;

use crate::input::KeyEvent;
#[cfg(not(windows))]
use crate::input::fallback;
use crate::session::{Config, Policy, Session};
use crate::store::{Connection, Store, unprotect};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, Vec2, ViewportCommand};
use std::time::{Duration, Instant};
use viewer::Tab;

pub const ACCENT: Color32 = Color32::from_rgb(222, 107, 53);
const BG: Color32 = Color32::from_rgb(24, 26, 31);
const PANEL: Color32 = Color32::from_rgb(33, 36, 43);
const CARD: Color32 = Color32::from_rgb(42, 46, 55);
const MUTED: Color32 = Color32::from_rgb(150, 156, 168);

pub struct App {
    store: Store,
    home: home::Home,
    tabs: Vec<Tab>,
    current: Option<usize>,
    fullscreen: bool,
    notice: Option<String>,
    clipboard: Clipboard,
    #[cfg(windows)]
    keys: std::sync::mpsc::Receiver<KeyEvent>,
    #[cfg(not(windows))]
    keyboard: fallback::Keyboard,
    #[cfg(not(windows))]
    pending_keys: Vec<KeyEvent>,
}

/// Portapapeles local, consultado de vez en cuando para detectar cambios.
struct Clipboard {
    dev: Option<arboard::Clipboard>,
    last: Option<String>,
    checked: Instant,
}

impl Clipboard {
    fn poll(&mut self) -> Option<String> {
        if self.checked.elapsed() < Duration::from_millis(500) {
            return None;
        }
        self.checked = Instant::now();
        let t = self.dev.as_mut()?.get_text().ok()?;
        if t.is_empty() || self.last.as_ref() == Some(&t) {
            return None;
        }
        self.last = Some(t.clone());
        Some(t)
    }
    fn set(&mut self, t: String) {
        #[cfg(windows)]
        let t = t.replace("\r\n", "\n").replace('\n', "\r\n");
        if let Some(d) = &mut self.dev {
            let _ = d.set_text(t.clone());
        }
        self.last = Some(t);
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext, open: Option<(String, u16)>) -> Self {
        style(&cc.egui_ctx);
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
            clipboard: Clipboard {
                dev: arboard::Clipboard::new().ok(),
                last: None,
                checked: Instant::now(),
            },
            #[cfg(windows)]
            keys,
            #[cfg(not(windows))]
            keyboard: Default::default(),
            #[cfg(not(windows))]
            pending_keys: vec![],
        };
        if let Some((host, port)) = open {
            app.connect_to(&cc.egui_ctx, host, port);
        }
        app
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
            if tab_button(ui, "Inicio", None, self.current.is_none()).0 {
                self.current = None;
            }
            for i in 0..self.tabs.len() {
                let t = &self.tabs[i];
                let (sel, x) =
                    tab_button(ui, &t.conn.title(), Some(t.color()), self.current == Some(i));
                if sel {
                    self.current = Some(i);
                }
                if x {
                    close = Some(i);
                }
            }
        });
        if let Some(i) = close {
            self.close(ui.ctx(), i);
        }
    }
}

/// Devuelve (elegida, cerrar).
fn tab_button(ui: &mut egui::Ui, text: &str, dot: Option<Color32>, on: bool) -> (bool, bool) {
    let mut cross = egui::Rect::NOTHING;
    let frame = egui::Frame::new()
        .fill(if on { CARD } else { PANEL })
        .corner_radius(CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 })
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(c) = dot {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, c);
            }
            let short: String = if text.chars().count() > 26 {
                text.chars().take(25).chain(['…']).collect()
            } else {
                text.into()
            };
            let label = RichText::new(short).color(if on { Color32::WHITE } else { MUTED });
            ui.add(egui::Label::new(label).selectable(false));
            if dot.is_some() {
                let x = egui::Label::new(RichText::new("×").color(MUTED)).selectable(false);
                cross = ui.add(x).rect.expand(5.0);
            }
        });
    let r = frame.response.interact(egui::Sense::click());
    let on_cross = r.interact_pointer_pos().is_some_and(|p| cross.contains(p));
    let close = dot.is_some() && (r.middle_clicked() || (r.clicked() && on_cross));
    (r.clicked() && !close, close)
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.visuals.panel_fill = BG;
        s.visuals.window_fill = PANEL;
        s.visuals.extreme_bg_color = Color32::from_rgb(17, 19, 23);
        s.visuals.selection.bg_fill = ACCENT;
        s.visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        s.spacing.button_padding = Vec2::new(10.0, 5.0);
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        for f in s.text_styles.values_mut() {
            f.size *= 1.1;
        }
    });
}

pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(ACCENT)
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, _raw: &mut egui::RawInput) {
        #[cfg(not(windows))]
        if self.keyboard_target().is_some() {
            self.pending_keys.extend(self.keyboard.take(&mut _raw.events));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let focused = ctx.input(|i| i.focused);
        let before = self.keyboard_target();

        // Teclado: se reparte antes de dibujar, con la pestaña que lo recibió.
        #[cfg(windows)]
        let keys: Vec<_> = self.keys.try_iter().collect();
        #[cfg(not(windows))]
        let keys = std::mem::take(&mut self.pending_keys);
        for k in keys {
            match k {
                KeyEvent::ToggleFullscreen => self.set_fullscreen(&ctx, !self.fullscreen),
                KeyEvent::Key { down, sym } => {
                    if let Some(i) = self.current {
                        self.tabs[i].key(down, sym);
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
                    bottom: 0,
                }))
                .show_separator_line(false)
                .show(ui, |ui| self.tab_bar(ui));
        }
        if let Some(n) = self.notice.clone() {
            egui::Panel::top("aviso").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(Color32::from_rgb(240, 190, 90), n);
                    if ui.button("Entendido").clicked() {
                        self.notice = None;
                    }
                })
            });
        }

        match self.current {
            None => {
                if let Some(a) = self.home.show(ui, &mut self.store) {
                    match a {
                        home::Action::Connect(host, port) => self.connect_to(&ctx, host, port),
                        home::Action::Open(c, pw) => self.open(&ctx, *c, pw),
                        home::Action::Changed => self.save(),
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
            #[cfg(not(windows))]
            let ups = self.keyboard.release_all();
            #[cfg(windows)]
            let ups = {
                crate::input::windows::update(false, true);
                self.keys.try_iter().collect::<Vec<_>>()
            };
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

        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if let Some(text) = t.session.take_clipboard()
                && t.conn.clipboard
            {
                self.clipboard.set(text);
            }
        }
        if let Some(i) = target {
            if self.tabs[i].conn.clipboard
                && let Some(text) = self.clipboard.poll()
            {
                self.tabs[i].session.send(crate::rfb::conn::Out::CutText(text));
            }
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        for t in &mut self.tabs {
            t.release_buttons();
            t.save_thumbnail(&self.store);
        }
    }
}
