//! Sesión que sobrevive a los cortes: conecta, vigila y vuelve a conectar
//! hasta que el usuario la cierra.
use crate::rfb::conn::{self, Events, Out, Params, Timing};
use crate::rfb::framebuffer::Framebuffer;
use crate::files::Files;
use crate::rfb::VncError;
use crate::rfb::ext::{Caps, FileMsg};
use std::net::{IpAddr, Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum State {
    Connecting { attempt: u32, last_error: Option<String> },
    Connected { since: Instant },
    /// Se cortó o no se pudo conectar; se reintentará en `next`.
    Waiting { attempt: u32, next: Instant, error: String },
    NeedPassword { error: Option<String> },
    /// Parada hasta que el usuario pida reintentar.
    Down { error: String },
    Closed,
}

#[derive(Clone, Copy, Debug)]
pub struct Policy {
    pub timing: Timing,
    pub first_delay: Duration,
    pub max_delay: Duration,
    /// Espera tras un rechazo de contraseña o bloqueo durante una reconexión.
    pub auth_delay: Duration,
    /// Una conexión que duró menos que esto no reinicia la espera.
    pub stable_after: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            timing: Timing::default(),
            first_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(5),
            auth_delay: Duration::from_secs(15),
            stable_after: Duration::from_secs(10),
        }
    }
}

/// Rechazos de contraseña seguidos que se toleran al reconectar antes de
/// volver a pedirla.
const AUTH_RETRIES: u32 = 3;

pub struct Config {
    pub host: String,
    pub port: u16,
    pub password: Option<String>,
    pub quality: Option<u8>,
    pub view_only: bool,
    pub auto_reconnect: bool,
    pub policy: Policy,
}

enum Ctl {
    Password(String),
    Retry,
    Stop,
}

pub(crate) struct Shared {
    fb: Arc<Mutex<Framebuffer>>,
    state: Mutex<State>,
    name: Mutex<String>,
    clip: Mutex<Option<String>>,
    last_clip: Mutex<Option<String>>,
    out: Mutex<Option<Sender<Out>>>,
    sock: Mutex<Option<TcpStream>>,
    view: Mutex<(Option<u8>, bool)>,
    auto: AtomicBool,
    pub(crate) stop: AtomicBool,
    pub(crate) caps: Mutex<Caps>,
    /// Respuestas de archivos. Solo se encolan si alguien las espera.
    file_tx: SyncSender<FileMsg>,
    pub(crate) file_wanted: AtomicBool,
    pub(crate) pending: AtomicUsize,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    pub(crate) fn wake(&self) {
        (self.wake)();
    }
    /// `false` si no hay conexión.
    pub(crate) fn send(&self, m: Out) -> bool {
        if let Out::Raw(d) = &m {
            self.pending.fetch_add(d.len(), Relaxed);
        }
        self.out.lock().unwrap().as_ref().is_some_and(|tx| tx.send(m).is_ok())
    }
    fn set(&self, s: State) {
        *self.state.lock().unwrap() = s;
        (self.wake)();
    }
    fn encodings(&self) -> Out {
        let (quality, view_only) = *self.view.lock().unwrap();
        // En modo «solo ver» el cursor remoto lo dibuja el servidor.
        Out::Encodings { quality, local_cursor: !view_only }
    }
}

struct Conn<'a> {
    sh: &'a Shared,
    tx: Sender<Out>,
    up: Mutex<Option<Instant>>,
}

impl Events for Conn<'_> {
    fn connected(&self, name: &str) {
        let now = Instant::now();
        *self.up.lock().unwrap() = Some(now);
        *self.sh.name.lock().unwrap() = name.to_owned();
        *self.sh.out.lock().unwrap() = Some(self.tx.clone());
        self.sh.set(State::Connected { since: now });
    }
    fn updated(&self) {
        (self.sh.wake)();
    }
    fn cut_text(&self, text: String) {
        *self.sh.last_clip.lock().unwrap() = Some(text.clone());
        *self.sh.clip.lock().unwrap() = Some(text);
        (self.sh.wake)();
    }
    fn caps(&self, caps: Caps) {
        *self.sh.caps.lock().unwrap() = caps;
        (self.sh.wake)();
    }
    fn file(&self, msg: FileMsg) {
        // Con la cola llena se frena la lectura de la red: control de flujo.
        if self.sh.file_wanted.load(Relaxed) {
            let _ = self.sh.file_tx.send(msg);
        }
    }
    fn stopped(&self) -> bool {
        self.sh.stop.load(Relaxed)
    }
    fn socket(&self, s: TcpStream) {
        *self.sh.sock.lock().unwrap() = Some(s);
    }
}

/// Acceso a la imagen desde otros hilos, sin alargar la vida de la sesión.
#[derive(Clone)]
pub struct Screen(Arc<Mutex<Framebuffer>>);

impl Screen {
    #[cfg(all(windows, test))]
    pub fn fixed(fb: Framebuffer) -> Self {
        Self(Arc::new(Mutex::new(fb)))
    }
    pub fn with<T>(&self, f: impl FnOnce(&mut Framebuffer) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }
}

pub struct Session {
    sh: Arc<Shared>,
    pub files: Files,
    ctl: Sender<Ctl>,
}

impl Session {
    pub fn start(c: Config, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (file_tx, file_rx) = sync_channel(64);
        let sh = Arc::new(Shared {
            fb: Arc::default(),
            state: Mutex::new(State::Connecting { attempt: 1, last_error: None }),
            name: Mutex::default(),
            clip: Mutex::default(),
            last_clip: Mutex::default(),
            out: Mutex::default(),
            sock: Mutex::default(),
            view: Mutex::new((c.quality, c.view_only)),
            auto: AtomicBool::new(c.auto_reconnect),
            stop: AtomicBool::new(false),
            caps: Mutex::default(),
            file_tx,
            file_wanted: AtomicBool::new(false),
            pending: AtomicUsize::new(0),
            wake: Box::new(wake),
        });
        let (ctl, rx) = channel();
        let s = sh.clone();
        std::thread::Builder::new()
            .name("vnc".into())
            .spawn(move || {
                run(&s, c, &rx);
                s.set(State::Closed);
            })
            .expect("no se pudo crear el hilo de la sesión");
        let files = Files::start(sh.clone(), file_rx);
        Self { sh, files, ctl }
    }

    pub fn state(&self) -> State {
        self.sh.state.lock().unwrap().clone()
    }
    pub fn is_connected(&self) -> bool {
        matches!(*self.sh.state.lock().unwrap(), State::Connected { .. })
    }
    pub fn remote_name(&self) -> String {
        self.sh.name.lock().unwrap().clone()
    }
    pub fn framebuffer(&self) -> &Mutex<Framebuffer> {
        &self.sh.fb
    }
    pub fn screen(&self) -> Screen {
        Screen(self.sh.fb.clone())
    }
    /// Dirección a la que está conectada.
    pub fn peer(&self) -> Option<IpAddr> {
        self.sh.sock.lock().unwrap().as_ref()?.peer_addr().ok().map(|a| a.ip())
    }
    pub fn take_clipboard(&self) -> Option<String> {
        self.sh.clip.lock().unwrap().take()
    }
    /// El último texto que envió el servidor, se haya recogido o no.
    pub fn last_remote_text(&self) -> Option<String> {
        self.sh.last_clip.lock().unwrap().clone()
    }
    /// Se descarta sin más si no hay conexión: reenviar teclas o clics
    /// antiguos a un equipo recién arrancado sería peligroso.
    pub fn send(&self, m: Out) {
        self.sh.send(m);
    }
    pub fn caps(&self) -> Caps {
        self.sh.caps.lock().unwrap().clone()
    }
    pub fn cut_text(&self, t: String) {
        let utf8 = self.sh.caps.lock().unwrap().utf8_clipboard();
        self.send(if utf8 { Out::CutTextUtf8(t) } else { Out::CutText(t) });
    }
    pub fn password(&self, p: String) {
        let _ = self.ctl.send(Ctl::Password(p));
    }
    pub fn retry_now(&self) {
        let _ = self.ctl.send(Ctl::Retry);
    }
    pub fn set_auto_reconnect(&self, on: bool) {
        self.sh.auto.store(on, Relaxed);
    }
    pub fn set_view(&self, quality: Option<u8>, view_only: bool) {
        *self.sh.view.lock().unwrap() = (quality, view_only);
        if view_only {
            let mut fb = self.sh.fb.lock().unwrap();
            fb.cursor = None;
            fb.cursor_generation += 1;
        }
        self.send(self.sh.encodings());
        let (w, h) = {
            let f = self.sh.fb.lock().unwrap();
            (f.w as u16, f.h as u16)
        };
        self.send(Out::Update { incremental: false, w, h });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.sh.stop.store(true, Relaxed);
        let _ = self.ctl.send(Ctl::Stop);
        self.send(Out::Close);
        if let Some(s) = self.sh.sock.lock().unwrap().take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

fn run(sh: &Shared, mut c: Config, ctl: &Receiver<Ctl>) {
    let p = c.policy;
    let mut attempt = 1;
    let mut delay = p.first_delay;
    let mut last_error = None;
    // La contraseña actual ya funcionó alguna vez.
    let mut trusted = false;
    let mut auth_failures = 0;
    loop {
        if sh.stop.load(Relaxed) {
            return;
        }
        sh.set(State::Connecting { attempt, last_error: last_error.take() });
        let (tx, rx) = channel();
        let ev = Conn { sh, tx: tx.clone(), up: Mutex::new(None) };
        let params = Params {
            host: &c.host,
            port: c.port,
            password: c.password.as_deref(),
            timing: p.timing,
            initial: sh.encodings(),
            pending: &sh.pending,
        };
        let Err(err) = conn::run(params, &sh.fb, &ev, &tx, rx);
        *sh.out.lock().unwrap() = None;
        *sh.sock.lock().unwrap() = None;
        *sh.caps.lock().unwrap() = Caps::default();
        if sh.file_wanted.load(Relaxed) {
            // Cola llena: quien espera ya verá que no hay conexión.
            let _ = sh.file_tx.try_send(FileMsg::Lost);
        }
        if sh.stop.load(Relaxed) {
            return;
        }
        if let Some(up) = *ev.up.lock().unwrap() {
            trusted = true;
            auth_failures = 0;
            attempt = 0;
            if up.elapsed() >= p.stable_after {
                delay = p.first_delay;
            }
        }
        let error = err.to_string();
        let mut wait = delay;
        match err {
            VncError::PasswordRequired | VncError::AuthFailed(_) => {
                auth_failures += 1;
                // Recién arrancado, un servidor puede rechazar una contraseña
                // buena mientras carga su configuración.
                if !(trusted && c.password.is_some() && auth_failures <= AUTH_RETRIES) {
                    trusted = false;
                    let shown = matches!(err, VncError::AuthFailed(_)).then_some(error);
                    sh.set(State::NeedPassword { error: shown });
                    loop {
                        match ctl.recv() {
                            Ok(Ctl::Password(pw)) => {
                                c.password = Some(pw);
                                break;
                            }
                            Ok(Ctl::Retry) => {}
                            Ok(Ctl::Stop) | Err(_) => return,
                        }
                    }
                    attempt = 1;
                    continue;
                }
                wait = p.auth_delay;
            }
            // Insistir deprisa alarga el bloqueo por intentos fallidos.
            VncError::Refused(_) => wait = p.auth_delay,
            _ => {}
        }
        let hopeless = matches!(err, VncError::Unsupported(_)) && !trusted;
        if hopeless || !sh.auto.load(Relaxed) {
            sh.set(State::Down { error });
            loop {
                match ctl.recv() {
                    Ok(Ctl::Retry) => break,
                    Ok(Ctl::Password(_)) => {}
                    Ok(Ctl::Stop) | Err(_) => return,
                }
            }
            attempt = 1;
            delay = p.first_delay;
            continue;
        }
        attempt += 1;
        let next = Instant::now() + wait;
        sh.set(State::Waiting { attempt, next, error: error.clone() });
        last_error = Some(error);
        delay = (delay * 2).min(p.max_delay);
        loop {
            match ctl.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(Ctl::Retry) | Err(RecvTimeoutError::Timeout) => break,
                Ok(Ctl::Password(_)) => {}
                Ok(Ctl::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}
