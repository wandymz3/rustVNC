//! Una conexión viva: hilo lector (el que llama a `run`) e hilo escritor,
//! que además vigila que el otro extremo siga ahí.
use super::decode::{self, Decoder};
use super::ext::{self, Caps, FileMsg, tight, ultra};
use super::framebuffer::Framebuffer;
use super::handshake::handshake;
use super::wire::Wire;
use super::{Rect, Result, VncError, enc, proto};
use socket2::{SockRef, TcpKeepalive};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub connect: Duration,
    /// Silencio tras el cual se pregunta al servidor si sigue ahí.
    pub probe_after: Duration,
    /// Silencio tras esa pregunta que se considera conexión muerta.
    pub dead_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            probe_after: Duration::from_secs(5),
            dead_after: Duration::from_secs(10),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    Pointer { x: u16, y: u16, buttons: u8 },
    Key { down: bool, sym: u32 },
    CutText(String),
    /// Texto para TightVNC con su portapapeles Unicode activado.
    CutTextUtf8(String),
    /// Muestra un monitor de UltraVNC (0 = el primero) o todos.
    Monitor { index: Option<u8>, count: u8 },
    /// Bloquea o devuelve el teclado y el ratón locales (UltraVNC).
    BlockInput(bool),
    /// Mensaje ya codificado (archivos). Cuenta para el control de flujo.
    Raw(Vec<u8>),
    /// Calidad JPEG (`None` = sin pérdida) y si el cursor lo dibuja el visor.
    Encodings { quality: Option<u8>, local_cursor: bool },
    Update { incremental: bool, w: u16, h: u16 },
    Close,
}

fn encode(m: &Out, b: &mut Vec<u8>) {
    match m {
        Out::Pointer { x, y, buttons } => {
            b.extend([5, *buttons]);
            b.extend(x.to_be_bytes());
            b.extend(y.to_be_bytes());
        }
        Out::Key { down, sym } => {
            b.extend([4, *down as u8, 0, 0]);
            b.extend(sym.to_be_bytes());
        }
        Out::CutText(t) => {
            let t: Vec<u8> = t
                .chars()
                .filter(|c| *c != '\r')
                .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
                .collect();
            b.extend([6, 0, 0, 0]);
            b.extend((t.len() as u32).to_be_bytes());
            b.extend(t);
        }
        Out::CutTextUtf8(t) => {
            b.extend(ext::tight_msg(tight::CUT_TEXT_UTF8, &[&ext::utf8(t)]));
        }
        Out::Monitor { index: Some(i), .. } => b.extend([254, *i, 0, 0]),
        // UltraVNC no tiene orden para «todos»: se llega avanzando desde el último.
        Out::Monitor { index: None, count } => {
            b.extend([254, count.saturating_sub(1), 0, 0]);
            b.extend([10, 0, 0, 0, 0, 0]);
        }
        Out::BlockInput(on) => b.extend([9, *on as u8, 0, 0]),
        Out::Raw(d) => b.extend(d),
        Out::Encodings { quality, local_cursor } => {
            let mut e = vec![enc::COPY_RECT, enc::TIGHT, enc::ZRLE, enc::HEXTILE, enc::RAW];
            e.extend([enc::DESKTOP_SIZE, enc::EXT_DESKTOP_SIZE, enc::LAST_RECT]);
            e.extend([enc::ULTRA_STATE, enc::ULTRA_FILES, enc::ULTRA_MONITORS]);
            if *local_cursor {
                e.push(enc::CURSOR);
            }
            e.push(enc::COMPRESS_0 + 2);
            if let Some(q) = quality {
                e.push(enc::QUALITY_0 + (*q).min(9) as i32);
            }
            b.extend([2, 0]);
            b.extend((e.len() as u16).to_be_bytes());
            e.iter().for_each(|e| b.extend(e.to_be_bytes()));
        }
        Out::Update { incremental, w, h } => {
            b.extend([3, *incremental as u8, 0, 0, 0, 0]);
            b.extend(w.to_be_bytes());
            b.extend(h.to_be_bytes());
        }
        Out::Close => {}
    }
}

/// 32 bits, color real, bytes en orden R, G, B, x.
const PIXEL_FORMAT: [u8; 20] =
    [0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];

struct Life {
    start: Instant,
    last_rx: AtomicU64,
    /// El servidor contestó alguna vez a un sondeo. Hasta entonces su
    /// silencio no prueba nada.
    answers: AtomicBool,
    probing: AtomicBool,
    dead: AtomicBool,
    /// Superado el saludo inicial.
    live: AtomicBool,
    /// El hilo escritor terminó: el lector debe dejarlo también.
    closed: AtomicBool,
}

impl Life {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

/// Lectura que se puede abandonar. No basta con cerrar el socket desde otro
/// hilo: en Windows eso no siempre despierta a un `recv` ya bloqueado. Tampoco
/// sirve un tiempo de espera del socket, que allí lo deja en estado indefinido.
struct Tap {
    sock: TcpStream,
    life: Arc<Life>,
    /// Espera máxima mientras dura el saludo inicial.
    handshake: Duration,
}

impl Read for Tap {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let t = Instant::now();
        while !readable(&self.sock, Duration::from_millis(250))? {
            if self.life.closed.load(Relaxed) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if !self.life.live.load(Relaxed) && t.elapsed() > self.handshake {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
        let n = self.sock.read(b)?;
        self.life.last_rx.store(self.life.now(), Relaxed);
        if n > 0 && self.life.probing.swap(false, Relaxed) {
            self.life.answers.store(true, Relaxed);
        }
        Ok(n)
    }
}

/// Espera a que haya datos, un cierre o un error que leer.
#[cfg(windows)]
fn readable(s: &TcpStream, t: Duration) -> io::Result<bool> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, WSAPOLLFD, WSAPoll};
    let mut p = WSAPOLLFD { fd: s.as_raw_socket() as _, events: POLLRDNORM, revents: 0 };
    // SAFETY: un único descriptor válido, vivo durante la llamada.
    match unsafe { WSAPoll(&mut p, 1, t.as_millis() as i32) } {
        n if n < 0 => Err(io::Error::last_os_error()),
        n => Ok(n > 0),
    }
}

#[cfg(unix)]
fn readable(s: &TcpStream, t: Duration) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    let mut p = libc::pollfd { fd: s.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: un único descriptor válido, vivo durante la llamada.
    match unsafe { libc::poll(&mut p, 1, t.as_millis() as i32) } {
        n if n < 0 => match io::Error::last_os_error() {
            e if e.kind() == io::ErrorKind::Interrupted => Ok(false),
            e => Err(e),
        },
        n => Ok(n > 0),
    }
}

pub trait Events: Sync {
    /// Autenticado; ya se puede enviar entrada por el canal.
    fn connected(&self, name: &str);
    fn updated(&self);
    fn cut_text(&self, text: String);
    fn caps(&self, caps: Caps);
    fn file(&self, msg: FileMsg);
    fn bell(&self) {}
    fn stopped(&self) -> bool;
    /// Entrega el socket para poder cortarlo desde otro hilo.
    fn socket(&self, s: TcpStream);
}

fn connect(host: &str, port: u16, t: Duration, ev: &dyn Events) -> Result<TcpStream> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|_| {
            VncError::Io(io::Error::other(format!("no se encuentra el equipo «{host}»")))
        })?
        .collect();
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for a in addrs {
        if ev.stopped() {
            break;
        }
        match TcpStream::connect_timeout(&a, t) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last.into())
}

pub struct Params<'a> {
    pub host: &'a str,
    pub port: u16,
    pub password: Option<&'a str>,
    pub timing: Timing,
    pub initial: Out,
    /// Bytes de archivos entregados y aún sin escribir en la red.
    pub pending: &'a AtomicUsize,
}

/// Conecta y atiende la sesión hasta que se corta. Nunca devuelve `Ok`.
pub fn run(
    p: Params,
    fb: &Mutex<Framebuffer>,
    ev: &dyn Events,
    tx: &Sender<Out>,
    rx: Receiver<Out>,
) -> Result<std::convert::Infallible> {
    let sock = connect(p.host, p.port, p.timing.connect, ev)?;
    let _ = sock.set_nodelay(true);
    let ka = TcpKeepalive::new()
        .with_time(Duration::from_secs(10))
        .with_interval(Duration::from_secs(2));
    let _ = SockRef::from(&sock).set_tcp_keepalive(&ka);
    sock.set_write_timeout(Some(p.timing.dead_after))?;
    let _ = SockRef::from(&sock).set_send_buffer_size(256 * 1024);
    ev.socket(sock.try_clone()?);
    if ev.stopped() {
        return Err(io::Error::from(io::ErrorKind::ConnectionAborted).into());
    }

    let life = Arc::new(Life {
        start: Instant::now(),
        last_rx: AtomicU64::new(0),
        answers: AtomicBool::new(false),
        probing: AtomicBool::new(false),
        dead: AtomicBool::new(false),
        live: AtomicBool::new(false),
        closed: AtomicBool::new(false),
    });
    let mut r = Wire::new(Tap {
        sock: sock.try_clone()?,
        life: life.clone(),
        // Un servidor a medio arrancar puede aceptar y quedarse callado.
        handshake: p.timing.dead_after,
    });
    let mut w = sock.try_clone()?;
    let init = handshake(&mut r, &mut w, p.password)?;
    life.live.store(true, Relaxed);
    fb.lock().unwrap().resize(init.width, init.height)?;

    w.write_all(&PIXEL_FORMAT)?;
    let mut hello = vec![];
    encode(&p.initial, &mut hello);
    encode(&update(false, init.width, init.height), &mut hello);
    // La primera petición, no incremental, sirve ya de primer sondeo.
    life.probing.store(true, Relaxed);
    let caps = Caps { tight: init.tight, ultra_block: 8192, ..Default::default() };
    if caps.utf8_clipboard() {
        hello.extend(ext::tight_msg(tight::ENABLE_CUT_TEXT_UTF8, &[]));
    }
    w.write_all(&hello)?;
    p.pending.store(0, Relaxed);
    ev.caps(caps.clone());
    ev.connected(&init.name);

    std::thread::scope(|s| {
        s.spawn(|| {
            writer(w, rx, &life, p.timing, p.pending);
            life.closed.store(true, Relaxed);
            let _ = sock.shutdown(Shutdown::Both);
        });
        let e = read_loop(&mut r, fb, ev, tx, caps).err();
        let _ = tx.send(Out::Close);
        let _ = sock.shutdown(Shutdown::Both);
        match e {
            Some(VncError::Io(_)) if life.dead.load(Relaxed) => {
                Err(io::Error::from(io::ErrorKind::TimedOut).into())
            }
            Some(e) => Err(e),
            None => unreachable!("read_loop solo termina con error"),
        }
    })
}

fn update(incremental: bool, w: usize, h: usize) -> Out {
    Out::Update { incremental, w: w as u16, h: h as u16 }
}

fn writer(mut w: TcpStream, rx: Receiver<Out>, life: &Life, t: Timing, pending: &AtomicUsize) {
    let tick = (t.probe_after / 4).min(Duration::from_millis(500));
    let mut probed_at = 0;
    let mut raw_until = 0;
    let mut buf = vec![];
    let raw = |m: &Out| if let Out::Raw(d) = m { d.len() } else { 0 };
    loop {
        let mut batch = vec![];
        match rx.recv_timeout(tick) {
            Ok(m) => batch.push(m),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // Lotes cortos: un archivo grande no debe retrasar teclado ni ratón.
        while batch.iter().map(raw).sum::<usize>() < 128 * 1024 {
            match rx.try_recv() {
                Ok(m) => batch.push(m),
                Err(_) => break,
            }
        }
        buf.clear();
        for (i, m) in batch.iter().enumerate() {
            if *m == Out::Close {
                return;
            }
            // Movimientos acumulados con los mismos botones: basta el último.
            if let (Out::Pointer { buttons: a, .. }, Some(Out::Pointer { buttons: b, .. })) =
                (m, batch.get(i + 1))
                && a == b
            {
                continue;
            }
            encode(m, &mut buf);
        }
        let (now, last) = (life.now(), life.last_rx.load(Relaxed));
        if life.probing.load(Relaxed) {
            let waited = now.saturating_sub(last.max(probed_at));
            // Subiendo un archivo, el sondeo espera su turno detrás de los datos.
            let limit = t.dead_after.as_millis() as u64 * if now < raw_until { 4 } else { 1 };
            if life.answers.load(Relaxed) && waited > limit {
                life.dead.store(true, Relaxed);
                return;
            }
        } else if now.saturating_sub(last) > t.probe_after.as_millis() as u64 {
            // Una petición no incremental obliga al servidor a contestar.
            encode(&update(false, 1, 1), &mut buf);
            probed_at = now;
            life.probing.store(true, Relaxed);
        }
        if !buf.is_empty() && w.write_all(&buf).is_err() {
            life.dead.store(true, Relaxed);
            return;
        }
        let sent = batch.iter().map(raw).sum::<usize>();
        if sent > 1024 {
            raw_until = life.now() + 60_000;
        }
        // Nadie más resta, así que no puede bajar de cero.
        pending.fetch_sub(sent.min(pending.load(Relaxed)), Relaxed);
    }
}

fn read_loop<R: Read>(
    r: &mut Wire<R>,
    fb: &Mutex<Framebuffer>,
    ev: &dyn Events,
    tx: &Sender<Out>,
    mut caps: Caps,
) -> Result<std::convert::Infallible> {
    let mut dec = Decoder::default();
    loop {
        match r.u8()? {
            0 => {
                r.u8()?;
                let n = r.u16()?;
                let size = |fb: &Mutex<Framebuffer>| {
                    let f = fb.lock().unwrap();
                    (f.w, f.h)
                };
                let before = size(fb);
                // Pedir ya lo siguiente ahorra una ida y vuelta por fotograma.
                let _ = tx.send(update(true, before.0, before.1));
                let mut resized = false;
                for _ in 0..n {
                    let [x, y, w, h] = [r.u16()?, r.u16()?, r.u16()?, r.u16()?].map(usize::from);
                    let rect = Rect { x, y, w, h };
                    match r.i32()? {
                        enc::LAST_RECT => break,
                        enc::CURSOR => {
                            let c = decode::cursor(r, rect)?;
                            let mut f = fb.lock().unwrap();
                            f.cursor = Some(c);
                            f.cursor_generation += 1;
                        }
                        enc::DESKTOP_SIZE => {
                            fb.lock().unwrap().resize(w, h)?;
                            resized = true;
                        }
                        enc::EXT_DESKTOP_SIZE => {
                            let screens = r.u8()?;
                            r.skip(3)?;
                            let mut list = vec![];
                            for _ in 0..screens {
                                r.skip(4)?;
                                let [x, y, w, h] = [r.u16()?, r.u16()?, r.u16()?, r.u16()?];
                                r.skip(4)?;
                                let [x, y, w, h] = [x, y, w, h].map(usize::from);
                                list.push(Rect { x, y, w, h });
                            }
                            // y != 0 con x == 1: rechazo a una petición nuestra.
                            if x != 1 || y == 0 {
                                let mut f = fb.lock().unwrap();
                                f.resize(w, h)?;
                                list.retain(|s| s.w > 0 && s.h > 0 && f.check(*s).is_ok());
                                list.sort_by_key(|s| (s.x, s.y));
                                f.screens = list;
                                resized = true;
                            }
                        }
                        e => dec.rect(r, fb, rect, e)?,
                    }
                }
                if resized && size(fb) != before {
                    let (w, h) = size(fb);
                    let _ = tx.send(update(false, w, h));
                }
                ev.updated();
            }
            1 => {
                r.skip(3)?;
                let n = r.u16()? as u64;
                r.skip(n * 6)?;
            }
            2 => ev.bell(),
            3 => {
                r.skip(3)?;
                let n = r.i32()?;
                // Longitud negativa: portapapeles extendido, que no pedimos.
                if !(0..=1 << 22).contains(&n) {
                    r.skip(n.unsigned_abs() as u64)?;
                    continue;
                }
                let t = r.vec(n as usize, 1 << 22)?;
                ev.cut_text(t.iter().map(|b| *b as char).collect());
            }
            7 => {
                let m = ext::read_ultra(r)?;
                if let FileMsg::Ultra { kind: ultra::VERSION, param, size, .. } = m {
                    caps.ultra = Some(param);
                    let block = size as usize;
                    if param >= 3 && (4096..=1 << 20).contains(&block) {
                        caps.ultra_block = block;
                    }
                    ev.caps(caps.clone());
                } else {
                    ev.file(m);
                }
            }
            // Charla de UltraVNC: longitudes negativas son abrir y cerrar.
            11 => {
                r.skip(3)?;
                let n = r.i32()?;
                r.skip(n.max(0) as u64)?;
            }
            // UltraVNC: cambio de estado; el 1 es la entrada local.
            0xAD => {
                r.skip(3)?;
                let (state, value) = (r.u32()?, r.u32()?);
                if state == 1 {
                    caps.local_input = Some(value != 0);
                    ev.caps(caps.clone());
                }
            }
            0xFC => {
                let [a, b, c] = r.array()?;
                // UltraVNC usa el mismo byte para anunciar sus monitores.
                if b == 0 && c == 0 {
                    caps.monitors = a;
                    ev.caps(caps.clone());
                    continue;
                }
                match u32::from_be_bytes([0xFC, a, b, c]) {
                    tight::CUT_TEXT_UTF8 => {
                        let n = r.u32()? as usize;
                        let t = r.vec(n, 1 << 24)?;
                        let t = String::from_utf8_lossy(&t);
                        ev.cut_text(t.trim_end_matches('\0').to_owned());
                    }
                    code => ev.file(ext::read_tight(r, code)?),
                }
            }
            t => return proto(format!("mensaje {t} desconocido")),
        }
    }
}
