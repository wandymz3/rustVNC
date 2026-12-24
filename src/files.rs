//! Archivos del equipo remoto. Un hilo por sesión hace las peticiones de una
//! en una; la interfaz encarga trabajos y consulta el estado.
//!
//! Las rutas remotas son siempre `/C:/carpeta/archivo`, y `/` es la lista de
//! unidades. Es la forma de TightVNC; para UltraVNC se traduce.
use crate::rfb::conn::Out;
use crate::rfb::ext::{self, Entry, FileMsg, FileProtocol, tight, ultra};
use crate::session::Shared;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Carpetas que Windows enseña traducidas y sin ruta: nombre en disco y en español.
pub const KNOWN: [(&str, &str); 6] = [
    ("Desktop", "Escritorio"),
    ("Documents", "Documentos"),
    ("Downloads", "Descargas"),
    ("Pictures", "Imágenes"),
    ("Music", "Música"),
    ("Videos", "Vídeos"),
];

const REPLY: Duration = Duration::from_secs(30);
const MAX_DEPTH: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Replace,
    KeepBoth,
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dest {
    Folder(PathBuf),
    /// Carpeta temporal; al acabar, la interfaz pone los archivos en el portapapeles.
    Clipboard,
}

enum Job {
    /// `None`: carpeta inicial (el escritorio, si se encuentra).
    List(Option<String>),
    Mkdir(String),
    Rename(String, String),
    Delete(Vec<(String, bool)>),
    /// `None`: el escritorio remoto. `~/Documents`: esa carpeta del usuario en
    /// sesión, con un nombre de [`KNOWN`].
    Upload(Vec<PathBuf>, Option<String>),
    Download(Vec<(String, bool)>, Dest),
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub upload: bool,
    pub name: String,
    pub done: u64,
    pub total: u64,
    pub speed: f64,
}

#[derive(Clone, Debug)]
pub enum Event {
    Ok(String),
    Error(String),
    Clipboard(Vec<PathBuf>),
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub path: String,
    pub entries: Vec<Entry>,
    pub loading: bool,
    pub progress: Option<Progress>,
    /// Nombre que ya existe; la interfaz contesta con [`Files::resolve`].
    pub conflict: Option<String>,
}

struct Ui {
    status: Mutex<Status>,
    events: Mutex<Vec<Event>>,
    cancel: AtomicBool,
    /// Trabajos encargados y sin acabar.
    queued: AtomicUsize,
}

pub struct Files {
    jobs: Sender<Job>,
    answers: Sender<Conflict>,
    ui: Arc<Ui>,
}

impl Files {
    pub(crate) fn start(sh: Arc<Shared>, rx: Receiver<FileMsg>) -> Self {
        let (jobs, job_rx) = channel();
        let (answers, answer_rx) = channel();
        let ui = Arc::new(Ui {
            status: Mutex::default(),
            events: Mutex::default(),
            cancel: AtomicBool::new(false),
            queued: AtomicUsize::new(0),
        });
        let w = Worker { sh, rx, ui: ui.clone(), answers: answer_rx, speed: (Instant::now(), 0) };
        std::thread::Builder::new()
            .name("archivos".into())
            .spawn(move || w.run(job_rx))
            .expect("no se pudo crear el hilo de archivos");
        Self { jobs, answers, ui }
    }

    fn job(&self, j: Job) {
        self.ui.queued.fetch_add(1, Relaxed);
        let _ = self.jobs.send(j);
    }
    pub fn status(&self) -> Status {
        let loading = self.ui.queued.load(Relaxed) > 0;
        Status { loading, ..self.ui.status.lock().unwrap().clone() }
    }
    pub fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut self.ui.events.lock().unwrap())
    }
    pub fn open(&self, path: Option<String>) {
        self.job(Job::List(path));
    }
    pub fn mkdir(&self, path: String) {
        self.job(Job::Mkdir(path));
    }
    pub fn rename(&self, from: String, to: String) {
        self.job(Job::Rename(from, to));
    }
    pub fn delete(&self, items: Vec<(String, bool)>) {
        self.job(Job::Delete(items));
    }
    pub fn upload(&self, local: Vec<PathBuf>, dir: Option<String>) {
        self.job(Job::Upload(local, dir));
    }
    pub fn download(&self, items: Vec<(String, bool)>, dest: Dest) {
        self.job(Job::Download(items, dest));
    }
    pub fn resolve(&self, c: Conflict) {
        let _ = self.answers.send(c);
    }
    pub fn cancel(&self) {
        self.ui.cancel.store(true, Relaxed);
    }
}

pub fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some((p, _)) if !p.is_empty() => p.into(),
        _ => "/".into(),
    }
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Los nombres vienen del otro equipo: no deben poder salir de la carpeta de
/// destino ni nombrar un dispositivo o un flujo alternativo.
fn safe_name(n: &str) -> bool {
    let stem = n.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.chars().count() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && !stem.ends_with(|c: char| c.is_ascii_alphabetic()));
    !n.is_empty()
        && !device
        && !n.ends_with(['.', ' '])
        && !n.contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c))
}

/// `nota.txt` -> `nota (2).txt`, el primero que no esté en uso.
fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (2..).map(|i| format!("{stem} ({i}){ext}")).find(|n| !taken(n)).unwrap()
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

type Res<T> = Result<T, String>;
const CANCELLED: &str = "Cancelado";

fn lost() -> String {
    "Se perdió la conexión durante la operación".into()
}

struct Worker {
    sh: Arc<Shared>,
    rx: Receiver<FileMsg>,
    ui: Arc<Ui>,
    answers: Receiver<Conflict>,
    /// Inicio y bytes de la transferencia en curso.
    speed: (Instant, u64),
}

/// Archivo por copiar: origen, destino y tamaño.
struct Item<S, D> {
    from: S,
    to: D,
    size: u64,
    modified: u64,
}

impl Worker {
    fn run(mut self, jobs: Receiver<Job>) {
        while let Ok(j) = jobs.recv() {
            self.ui.cancel.store(false, Relaxed);
            self.answers.try_iter().for_each(drop);
            // Restos de una operación anterior interrumpida.
            self.rx.try_iter().for_each(drop);
            self.sh.file_wanted.store(true, Relaxed);
            let r = self.job(j);
            self.sh.file_wanted.store(false, Relaxed);
            // Despierta al lector si estaba esperando sitio en la cola.
            while self.rx.recv_timeout(Duration::from_millis(1)).is_ok() {}
            let mut st = self.ui.status.lock().unwrap();
            st.progress = None;
            st.conflict = None;
            drop(st);
            match r {
                Ok(None) => {}
                Ok(Some(e)) => self.ui.events.lock().unwrap().push(e),
                Err(e) => self.ui.events.lock().unwrap().push(Event::Error(e)),
            }
            self.ui.queued.fetch_sub(1, Relaxed);
            self.sh.wake();
        }
    }

    fn job(&mut self, j: Job) -> Res<Option<Event>> {
        let p = self.protocol()?;
        if let FileProtocol::Ultra { .. } = p {
            self.ultra_permission()?;
        }
        let current = self.ui.status.lock().unwrap().path.clone();
        let event = match j {
            Job::List(path) => {
                let path = match path {
                    Some(p) => p,
                    None => self.desktop(p).unwrap_or_else(|| "/".into()),
                };
                self.show(p, path)?;
                return Ok(None);
            }
            Job::Mkdir(path) => self.mkdir(p, &path).map(|_| None),
            Job::Rename(a, b) => self.rename(p, &a, &b).map(|_| None),
            Job::Delete(items) => {
                let n = items.len();
                items
                    .into_iter()
                    .try_for_each(|(path, dir)| self.delete(p, &path, dir, 0))
                    .map(|_| Some(Event::Ok(plural(n, "eliminado"))))
            }
            Job::Upload(local, dir) => {
                let dir = match dir {
                    Some(d) if d.starts_with("~/") => match &d[2..] {
                        "Desktop" => self.desktop(p),
                        name => self.known(p, name),
                    }
                    .ok_or("No encuentro esa carpeta en el equipo remoto. Ábrela en el panel Archivos y pega allí.")?,
                    Some(d) => d,
                    None => self.desktop(p).ok_or(
                        "No encuentro el escritorio remoto. Abre Archivos y pega en la carpeta que quieras.",
                    )?,
                };
                self.upload(p, local, &dir).map(Some)
            }
            Job::Download(items, dest) => return self.download(p, items, dest).map(Some),
        };
        // La carpeta que se está viendo pudo cambiar, también si algo falló.
        if !current.is_empty() && self.protocol().is_ok() {
            let _ = self.show(p, current);
        }
        event
    }

    fn protocol(&self) -> Res<FileProtocol> {
        self.sh
            .caps
            .lock()
            .unwrap()
            .files()
            .ok_or_else(|| "El servidor no permite transferir archivos".into())
    }

    fn show(&mut self, p: FileProtocol, path: String) -> Res<()> {
        let mut entries = self.list(p, &path)?;
        entries.sort_by_cached_key(|e| (!e.dir, natural(&e.name)));
        let mut st = self.ui.status.lock().unwrap();
        st.path = path;
        st.entries = entries;
        Ok(())
    }

    // --- Mensajes ---------------------------------------------------------

    fn cancelled(&self) -> bool {
        self.ui.cancel.load(Relaxed) || self.sh.stop.load(Relaxed)
    }

    fn send(&self, d: Vec<u8>) -> Res<()> {
        // No acumular en memoria más de lo que la red va sacando.
        while self.sh.pending.load(Relaxed) > 512 * 1024 {
            if self.sh.stop.load(Relaxed) || self.sh.caps.lock().unwrap().files().is_none() {
                return Err(lost());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if self.sh.send(Out::Raw(d)) { Ok(()) } else { Err(lost()) }
    }

    fn recv(&self) -> Res<FileMsg> {
        let start = Instant::now();
        loop {
            match self.rx.recv_timeout(Duration::from_millis(250)) {
                Ok(FileMsg::Lost) | Err(RecvTimeoutError::Disconnected) => return Err(lost()),
                Ok(m) => return Ok(m),
                Err(RecvTimeoutError::Timeout) => {
                    if self.sh.stop.load(Relaxed) || self.sh.caps.lock().unwrap().files().is_none()
                    {
                        return Err(lost());
                    }
                    if start.elapsed() > REPLY {
                        return Err("El servidor no contesta a la petición de archivos".into());
                    }
                }
            }
        }
    }

    /// Petición de TightVNC que solo contesta «hecho».
    fn ask(&self, code: u32, parts: &[&[u8]]) -> Res<()> {
        self.send(ext::tight_msg(code, parts))?;
        match self.recv()? {
            FileMsg::Done(c) if c == code => Ok(()),
            FileMsg::Failed(e) => Err(e),
            m => Err(unexpected(&m)),
        }
    }

    /// Espera un mensaje de UltraVNC de alguno de estos tipos.
    fn ultra_wait(&self, kinds: &[u8]) -> Res<(u8, u16, u32, Vec<u8>, u32)> {
        loop {
            match self.recv()? {
                FileMsg::Ultra { kind, param, size, data, size_high } if kinds.contains(&kind) => {
                    return Ok((kind, param, size, data, size_high));
                }
                FileMsg::Ultra { .. } => {}
                m => return Err(unexpected(&m)),
            }
        }
    }

    fn ultra_permission(&self) -> Res<()> {
        self.send(ext::ultra_msg(ultra::ABORT, 3, 0, &[]))?;
        let (_, _, size, ..) = self.ultra_wait(&[ultra::ACCESS, ultra::ABORT])?;
        if size == 1 {
            Ok(())
        } else {
            Err("El servidor UltraVNC tiene desactivada la transferencia de archivos".into())
        }
    }

    // --- Operaciones ------------------------------------------------------

    fn list(&self, p: FileProtocol, path: &str) -> Res<Vec<Entry>> {
        match p {
            FileProtocol::Tight => {
                self.send(ext::tight_msg(tight::LIST, &[&[0], &ext::utf8(path)]))?;
                match self.recv()? {
                    FileMsg::List(l) => {
                        Ok(l.into_iter().filter(|e| e.name != "." && e.name != "..").collect())
                    }
                    FileMsg::Failed(e) => Err(e),
                    m => Err(unexpected(&m)),
                }
            }
            FileProtocol::Ultra { unicode, .. } => {
                Ok(self.ultra_list(&ultra_path(path, true), unicode)?.1)
            }
        }
    }

    /// Devuelve también la ruta que el servidor dice haber abierto.
    fn ultra_list(&self, dir: &str, unicode: bool) -> Res<(String, Vec<Entry>)> {
        if dir.is_empty() {
            self.send(ext::ultra_msg(ultra::DIR_REQUEST, 2, 0, &[]))?;
            let (.., data, _) = self.ultra_wait(&[ultra::DIR_PACKET])?;
            // «C:l\0D:c\0»: letra, dos puntos y tipo de unidad.
            let drives = data.split(|b| *b == 0).filter(|d| d.len() >= 2).map(|d| Entry {
                name: String::from_utf8_lossy(&d[..2]).into_owned(),
                dir: true,
                size: 0,
                modified: 0,
            });
            return Ok((String::new(), drives.collect()));
        }
        let flag = if unicode { ultra::UNICODE } else { 0 };
        self.send(ext::ultra_msg(ultra::DIR_REQUEST, 1 | flag, 0, &encode(dir, unicode)))?;
        let mut path = None;
        let mut out = vec![];
        loop {
            let (_, param, _, data, _) = self.ultra_wait(&[ultra::DIR_PACKET])?;
            let kind = param & !ultra::UNICODE;
            if data.is_empty() {
                // Los servidores antiguos avisan del error acabando sin más.
                return match path {
                    Some(p) if kind == 0 => Ok((p, out)),
                    _ => Err("No se puede abrir esa carpeta".into()),
                };
            }
            if path.is_none() {
                path = Some(decode(&data, unicode));
            } else if let Some(e) = ext::ultra_entry(&data, param & ultra::UNICODE != 0)
                && e.name != "."
                && e.name != ".."
            {
                out.push(e);
            }
        }
    }

    fn desktop(&self, p: FileProtocol) -> Option<String> {
        if let FileProtocol::Ultra { unicode, .. } = p
            && let Ok((path, _)) = self.ultra_list("[ Desktop ]", unicode)
        {
            let path = format!("/{}", path.trim_end_matches('\\').replace('\\', "/"));
            // Como servicio puede contestar con el escritorio del sistema.
            let low = path.to_lowercase();
            if low.contains("/users/") && !low.contains("/public/") {
                return Some(path);
            }
        }
        self.known(p, "Desktop")
    }

    /// Escritorio, Documentos… del usuario en sesión, por su nombre en disco.
    fn known(&self, p: FileProtocol, name: &str) -> Option<String> {
        let home = self.active_home(p)?;
        let mut places = vec![join(&home, name)];
        let translated = KNOWN.iter().find(|k| k.0 == name).map_or(name, |k| k.1);
        for e in self.list(p, &home).ok()? {
            if e.dir && e.name.starts_with("OneDrive") {
                let cloud = join(&home, &e.name);
                places.extend([name, translated].map(|d| join(&cloud, d)));
            }
        }
        // Con OneDrive suele quedar la carpeta antigua, ya sin uso.
        places
            .into_iter()
            .filter_map(|d| {
                let used = self.list(p, &d).ok()?.iter().map(|e| e.modified).max().unwrap_or(0);
                Some((used, d))
            })
            .max_by_key(|d| d.0)
            .map(|d| d.1)
    }

    /// Carpeta del usuario cuya sesión está en marcha: Windows toca sin parar
    /// los datos de programa de quien la usa. La fecha de la propia carpeta del
    /// usuario no sirve, porque casi nunca cambia.
    fn active_home(&self, p: FileProtocol) -> Option<String> {
        let skip = ["public", "default", "default user", "all users", "defaultapppool"];
        let mut users = self.list(p, "/C:/Users").ok()?;
        users.retain(|u| u.dir && !skip.contains(&u.name.to_lowercase().as_str()));
        users
            .into_iter()
            .map(|u| {
                let home = join("/C:/Users", &u.name);
                let used = ["AppData/Local", "AppData/Local/Microsoft/Windows", "AppData/Roaming/Microsoft/Windows"]
                    .iter()
                    .filter_map(|d| self.list(p, &join(&home, d)).ok())
                    .flatten()
                    .map(|e| e.modified)
                    .max();
                (used.unwrap_or(0), u.modified, home)
            })
            .max()
            .map(|u| u.2)
    }

    fn ultra_command(&self, cmd: u16, text: &str, unicode: bool, err: &str) -> Res<()> {
        self.send(ext::ultra_msg(ultra::COMMAND, cmd, 0, &encode(text, unicode)))?;
        let (_, _, size, ..) = self.ultra_wait(&[ultra::COMMAND_RETURN])?;
        if size == 0 { Ok(()) } else { Err(err.into()) }
    }

    fn mkdir(&self, p: FileProtocol, path: &str) -> Res<()> {
        match p {
            FileProtocol::Tight => self.ask(tight::MKDIR, &[&ext::utf8(path)]),
            FileProtocol::Ultra { unicode, .. } => {
                self.ultra_command(1, &ultra_path(path, false), unicode, "No se pudo crear la carpeta")
            }
        }
    }

    fn rename(&self, p: FileProtocol, from: &str, to: &str) -> Res<()> {
        // UltraVNC renombra encima de lo que haya sin avisar.
        let name = file_name(to);
        if !same(file_name(from), name)
            && self.list(p, &parent(to))?.iter().any(|e| same(&e.name, name))
        {
            return Err(format!("Ya existe «{name}» en esa carpeta"));
        }
        match p {
            FileProtocol::Tight => {
                self.ask(tight::RENAME, &[&ext::utf8(from), &ext::utf8(to)])
            }
            FileProtocol::Ultra { unicode, .. } => {
                let names = format!("{}*{}", ultra_path(from, false), ultra_path(to, false));
                self.ultra_command(5, &names, unicode, "No se pudo cambiar el nombre")
            }
        }
    }

    fn delete(&self, p: FileProtocol, path: &str, dir: bool, depth: usize) -> Res<()> {
        if self.cancelled() {
            return Err(CANCELLED.into());
        }
        if dir && depth < MAX_DEPTH {
            for e in self.list(p, path)? {
                self.delete(p, &join(path, &e.name), e.dir, depth + 1)?;
            }
        }
        match p {
            FileProtocol::Tight => self.ask(tight::REMOVE, &[&ext::utf8(path)]),
            FileProtocol::Ultra { unicode, .. } => {
                let e = format!("No se pudo eliminar «{}»", file_name(path));
                self.ultra_command(4, &ultra_path(path, false), unicode, &e)
            }
        }
    }

    // --- Copias -----------------------------------------------------------

    fn begin(&mut self, upload: bool, total: u64) {
        self.speed = (Instant::now(), 0);
        self.ui.status.lock().unwrap().progress =
            Some(Progress { upload, total, ..Default::default() });
        self.sh.wake();
    }

    fn advance(&mut self, name: &str, bytes: u64) {
        self.speed.1 += bytes;
        let mut st = self.ui.status.lock().unwrap();
        if let Some(p) = &mut st.progress {
            p.name = name.into();
            p.done = self.speed.1;
            p.speed = self.speed.1 as f64 / self.speed.0.elapsed().as_secs_f64().max(0.1);
        }
        drop(st);
        self.sh.wake();
    }

    fn conflict(&self, name: &str) -> Res<Conflict> {
        self.ui.status.lock().unwrap().conflict = Some(name.into());
        self.sh.wake();
        let r = loop {
            match self.answers.recv_timeout(Duration::from_millis(250)) {
                Ok(c) => break c,
                Err(RecvTimeoutError::Timeout) if !self.cancelled() => {}
                Err(_) => break Conflict::Cancel,
            }
        };
        self.ui.status.lock().unwrap().conflict = None;
        if r == Conflict::Cancel { Err(CANCELLED.into()) } else { Ok(r) }
    }

    fn upload(&mut self, p: FileProtocol, local: Vec<PathBuf>, dir: &str) -> Res<Event> {
        if dir == "/" {
            return Err("Elige primero una unidad o carpeta de destino".into());
        }
        let mut there: Vec<String> =
            self.list(p, dir)?.into_iter().map(|e| e.name).collect();
        let (mut dirs, mut files) = (vec![], vec![]);
        for l in &local {
            let name = l.file_name().ok_or("Ruta no válida")?.to_string_lossy().into_owned();
            let mut target = name.clone();
            if there.iter().any(|t| same(t, &name)) && self.conflict(&name)? == Conflict::KeepBoth {
                target = free_name(&name, |n| there.iter().any(|t| same(t, n)));
            }
            there.push(target.clone());
            local_tree(l, join(dir, &target), &mut dirs, &mut files, 0)?;
        }
        self.begin(true, files.iter().map(|f| f.size).sum());
        for d in dirs {
            // Falla si ya existe, que es justo lo que se quiere.
            if self.mkdir(p, &d).is_err() && self.list(p, &d).is_err() {
                return Err(format!("No se pudo crear la carpeta «{}»", file_name(&d)));
            }
        }
        for f in &files {
            if self.cancelled() {
                return Err(CANCELLED.into());
            }
            self.advance(file_name(&f.to), 0);
            match p {
                FileProtocol::Tight => self.tight_upload(f),
                FileProtocol::Ultra { unicode, block } => self.ultra_upload(p, f, unicode, block),
            }
            .map_err(|e| describe(file_name(&f.to), e))?;
        }
        Ok(Event::Ok(format!("{} a {}", plural(local.len(), "copiado"), pretty(dir))))
    }

    fn tight_upload(&mut self, f: &Item<PathBuf, String>) -> Res<()> {
        let mut src = fs::File::open(&f.from).map_err(|e| e.to_string())?;
        // Se sube con otro nombre y se renombra al final: si algo falla, el
        // archivo que hubiera antes sigue intacto.
        let tmp = format!("{}.rustvnc-parcial", f.to);
        let path = ext::utf8(&tmp);
        self.ask(tight::UPLOAD_START, &[&path, &[1], &0u64.to_be_bytes()])?;
        let copied = self.tight_send(&mut src, file_name(&f.to));
        // Cierra el archivo remoto aunque la copia fallara: si no, no se puede borrar.
        let end = self.ask(tight::UPLOAD_END, &[&[0, 0], &f.modified.to_be_bytes()]);
        let done = copied.and(end).and_then(|_| {
            let name = file_name(&f.to);
            if self.list(FileProtocol::Tight, &parent(&f.to))?.iter().any(|e| same(&e.name, name)) {
                self.ask(tight::REMOVE, &[&ext::utf8(&f.to)])?;
            }
            self.ask(tight::RENAME, &[&path, &ext::utf8(&f.to)])
        });
        if done.is_err() {
            let _ = self.ask(tight::REMOVE, &[&path]);
        }
        done
    }

    fn tight_send(&mut self, src: &mut fs::File, name: &str) -> Res<()> {
        const WINDOW: usize = 8;
        let mut buf = vec![0; 64 * 1024];
        let mut waiting = 0;
        let mut result = Ok(());
        let mut eof = false;
        loop {
            if self.cancelled() && result.is_ok() {
                result = Err(CANCELLED.into());
            }
            while !eof && result.is_ok() && waiting < WINDOW {
                let n = match src.read(&mut buf) {
                    Ok(n) => n,
                    Err(e) => {
                        result = Err(e.to_string());
                        break;
                    }
                };
                if n == 0 {
                    eof = true;
                    break;
                }
                let len = (n as u32).to_be_bytes();
                self.send(ext::tight_msg(tight::UPLOAD_DATA, &[&[0], &len, &len, &buf[..n]]))?;
                waiting += 1;
                self.advance(name, n as u64);
            }
            if waiting == 0 {
                return result;
            }
            match self.recv()? {
                FileMsg::Done(tight::UPLOAD_DATA) => {}
                FileMsg::Failed(e) => result = result.and(Err(e)),
                m => return Err(unexpected(&m)),
            }
            waiting -= 1;
        }
    }

    fn ultra_upload(
        &mut self,
        p: FileProtocol,
        f: &Item<PathBuf, String>,
        unicode: bool,
        block: usize,
    ) -> Res<()> {
        let mut src = fs::File::open(&f.from).map_err(|e| e.to_string())?;
        let name = format!("{},{}", ultra_path(&f.to, false), ultra_date(f.modified));
        let mut m = ext::ultra_msg(ultra::OFFER, 0, f.size as u32, &encode(&name, unicode));
        m.extend(((f.size >> 32) as u32).to_be_bytes());
        self.send(m)?;
        if self.ultra_wait(&[ultra::ACCEPT])?.2 == u32::MAX {
            return Err("el servidor no puede crear el archivo (permisos o espacio)".into());
        }
        let mut buf = vec![0; block];
        let mut left = f.size;
        while left > 0 {
            if self.cancelled() {
                self.send(ext::ultra_msg(ultra::ABORT, 0, 0, &[]))?;
                return Err(CANCELLED.into());
            }
            let n = left.min(block as u64) as usize;
            if let Err(e) = src.read_exact(&mut buf[..n]) {
                self.send(ext::ultra_msg(ultra::ABORT, 0, 0, &[]))?;
                return Err(e.to_string());
            }
            self.send(ext::ultra_msg(ultra::FILE_PACKET, 0, 0, &buf[..n]))?;
            left -= n as u64;
            self.advance(file_name(&f.to), n as u64);
        }
        self.send(ext::ultra_msg(ultra::END_OF_FILE, 0, 0, &[]))?;
        // UltraVNC no confirma la subida: se comprueba mirando la carpeta.
        let name = file_name(&f.to);
        let ok = self.list(p, &parent(&f.to))?;
        if ok.iter().any(|e| same(&e.name, name) && e.size == f.size) {
            Ok(())
        } else {
            Err("el servidor no terminó de guardar el archivo".into())
        }
    }

    fn download(
        &mut self,
        p: FileProtocol,
        items: Vec<(String, bool)>,
        dest: Dest,
    ) -> Res<Event> {
        let dir = match &dest {
            Dest::Folder(d) => d.clone(),
            Dest::Clipboard => clipboard_dir()?,
        };
        let (mut dirs, mut files, mut tops) = (vec![], vec![], vec![]);
        for (path, is_dir) in items {
            let name = file_name(&path).to_owned();
            if !safe_name(&name) {
                return Err(format!("«{name}» no es un nombre válido en Windows"));
            }
            let mut to = dir.join(&name);
            if (to.exists() || tops.contains(&to)) && self.conflict(&name)? == Conflict::KeepBoth {
                to = dir.join(free_name(&name, |n| dir.join(n).exists()));
            }
            tops.push(to.clone());
            if is_dir {
                self.remote_tree(p, &path, to, &mut dirs, &mut files, 0)?;
            } else {
                let e = self.list(p, &parent(&path))?.into_iter().find(|e| e.name == name);
                let e = e.ok_or_else(|| format!("«{name}» ya no existe"))?;
                files.push(Item { from: path, to, size: e.size, modified: e.modified });
            }
        }
        self.begin(false, files.iter().map(|f| f.size).sum());
        for d in dirs {
            fs::create_dir_all(&d).map_err(|e| describe(&d.display().to_string(), e))?;
        }
        for f in &files {
            if self.cancelled() {
                return Err(CANCELLED.into());
            }
            let name = file_name(&f.from).to_owned();
            self.advance(&name, 0);
            let mut tmp = f.to.clone().into_os_string();
            tmp.push(".rustvnc-parcial");
            let tmp = PathBuf::from(tmp);
            let r = self.download_one(p, f, &tmp, &name);
            if r.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            r.map_err(|e| describe(&name, e))?;
        }
        Ok(match dest {
            Dest::Clipboard => Event::Clipboard(tops),
            Dest::Folder(d) => {
                Event::Ok(format!("{} a {}", plural(tops.len(), "copiado"), d.display()))
            }
        })
    }

    fn remote_tree(
        &self,
        p: FileProtocol,
        from: &str,
        to: PathBuf,
        dirs: &mut Vec<PathBuf>,
        files: &mut Vec<Item<String, PathBuf>>,
        depth: usize,
    ) -> Res<()> {
        if depth > MAX_DEPTH {
            return Err("Demasiadas carpetas anidadas".into());
        }
        if self.cancelled() {
            return Err(CANCELLED.into());
        }
        dirs.push(to.clone());
        for e in self.list(p, from)? {
            if !safe_name(&e.name) {
                return Err(format!("«{}» no es un nombre válido en Windows", e.name));
            }
            let (f, t) = (join(from, &e.name), to.join(&e.name));
            if e.dir {
                self.remote_tree(p, &f, t, dirs, files, depth + 1)?;
            } else {
                files.push(Item { from: f, to: t, size: e.size, modified: e.modified });
            }
        }
        Ok(())
    }

    fn download_one(
        &mut self,
        p: FileProtocol,
        f: &Item<String, PathBuf>,
        tmp: &Path,
        name: &str,
    ) -> Res<()> {
        let mut out = fs::File::create(tmp).map_err(|e| e.to_string())?;
        match p {
            FileProtocol::Tight => self.tight_receive(f, &mut out, name)?,
            FileProtocol::Ultra { unicode, .. } => self.ultra_receive(f, &mut out, name, unicode)?,
        }
        if f.modified > 0 {
            let _ = out.set_modified(UNIX_EPOCH + Duration::from_millis(f.modified));
        }
        drop(out);
        fs::rename(tmp, &f.to).map_err(|e| e.to_string())
    }

    fn tight_receive(
        &mut self,
        f: &Item<String, PathBuf>,
        out: &mut fs::File,
        name: &str,
    ) -> Res<()> {
        const WINDOW: usize = 8;
        self.ask(tight::DOWNLOAD_START, &[&ext::utf8(&f.from), &0u64.to_be_bytes()])?;
        let mut waiting = 0;
        let mut result = Ok(());
        let mut eof = false;
        loop {
            if self.cancelled() && result.is_ok() {
                result = Err(CANCELLED.into());
            }
            while !eof && result.is_ok() && waiting < WINDOW {
                let size = (64 * 1024u32).to_be_bytes();
                self.send(ext::tight_msg(tight::DOWNLOAD_DATA, &[&[0], &size]))?;
                waiting += 1;
            }
            if waiting == 0 {
                return result;
            }
            waiting -= 1;
            match self.recv()? {
                FileMsg::Data(d) if result.is_ok() => {
                    result = out.write_all(&d).map_err(|e| e.to_string());
                    self.advance(name, d.len() as u64);
                }
                FileMsg::Data(_) => {}
                FileMsg::End => eof = true,
                // Tras el final, las peticiones adelantadas fallan: es normal.
                FileMsg::Failed(_) if eof => {}
                FileMsg::Failed(e) => result = result.and(Err(e)),
                m => return Err(unexpected(&m)),
            }
        }
    }

    fn ultra_receive(
        &mut self,
        f: &Item<String, PathBuf>,
        out: &mut fs::File,
        name: &str,
        unicode: bool,
    ) -> Res<()> {
        let path = encode(&ultra_path(&f.from, false), unicode);
        self.send(ext::ultra_msg(ultra::FILE_REQUEST, 0, 0, &path))?;
        let (.., low, _, high) = self.ultra_wait(&[ultra::FILE_HEADER])?;
        if low == u32::MAX && high == u32::MAX {
            return Err("el servidor no puede leer el archivo".into());
        }
        let size = (high as u64) << 32 | low as u64;
        self.send(ext::ultra_msg(ultra::FILE_HEADER, 0, 0, &[]))?;
        let mut got = 0;
        let mut result = Ok(());
        loop {
            if self.cancelled() && result.is_ok() {
                self.send(ext::ultra_msg(ultra::ABORT, 0, 0, &[]))?;
                result = Err(CANCELLED.into());
            }
            let kinds = [ultra::FILE_PACKET, ultra::END_OF_FILE, ultra::ABORT];
            let (kind, _, packed, data, _) = self.ultra_wait(&kinds)?;
            match kind {
                ultra::FILE_PACKET if result.is_ok() => {
                    let saved = if packed == 1 {
                        inflate(&data).and_then(|d| out.write_all(&d).map(|_| d.len()))
                    } else {
                        out.write_all(&data).map(|_| data.len())
                    };
                    match saved {
                        Ok(n) => {
                            got += n as u64;
                            self.advance(name, n as u64);
                        }
                        Err(e) => {
                            self.send(ext::ultra_msg(ultra::ABORT, 0, 0, &[]))?;
                            result = Err(e.to_string());
                        }
                    }
                }
                ultra::FILE_PACKET => {}
                ultra::END_OF_FILE if got == size => return result,
                _ => return result.and(Err("la copia se interrumpió".into())),
            }
        }
    }
}

fn inflate(d: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut v = vec![];
    flate2::read::ZlibDecoder::new(d).take(1 << 24).read_to_end(&mut v)?;
    Ok(v)
}

fn local_tree(
    from: &Path,
    to: String,
    dirs: &mut Vec<String>,
    files: &mut Vec<Item<PathBuf, String>>,
    depth: usize,
) -> Res<()> {
    let err = |e: std::io::Error| describe(&from.display().to_string(), e);
    // Un enlace dentro de una carpeta podría formar un bucle; suelto, se sigue.
    let meta = if depth == 0 { fs::metadata(from) } else { fs::symlink_metadata(from) };
    let meta = meta.map_err(err)?;
    if meta.is_dir() {
        if depth > MAX_DEPTH {
            return Err("Demasiadas carpetas anidadas".into());
        }
        dirs.push(to.clone());
        for e in fs::read_dir(from).map_err(err)? {
            let e = e.map_err(err)?;
            let t = join(&to, &e.file_name().to_string_lossy());
            local_tree(&e.path(), t, dirs, files, depth + 1)?;
        }
    } else if meta.is_file() {
        let modified = meta.modified().unwrap_or_else(|_| SystemTime::now());
        let modified = modified.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        files.push(Item { from: from.into(), to, size: meta.len(), modified });
    }
    Ok(())
}

/// Carpeta nueva para lo copiado al portapapeles. Las de hace más de un día
/// se borran: ya no deberían estar pegándose.
fn clipboard_dir() -> Res<PathBuf> {
    let base = std::env::temp_dir().join("RustVNC-portapapeles");
    if let Ok(old) = fs::read_dir(&base) {
        for e in old.flatten() {
            let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok());
            if age.is_some_and(|a| a > Duration::from_secs(24 * 3600)) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let dir = base.join(stamp.to_string());
    fs::create_dir_all(&dir).map_err(|e| describe(&dir.display().to_string(), e))?;
    Ok(dir)
}

fn describe(name: &str, e: impl std::fmt::Display) -> String {
    let e = e.to_string();
    if e == CANCELLED { e } else { format!("«{name}»: {e}") }
}

fn unexpected(m: &FileMsg) -> String {
    let m: String = format!("{m:?}").chars().take(60).collect();
    format!("Respuesta inesperada del servidor: {m}")
}

/// Orden del Explorador: «foto 2» va antes que «foto 10».
fn natural(name: &str) -> Vec<(u128, String)> {
    let (mut out, mut text, mut digits) = (vec![], String::new(), String::new());
    for c in name.to_lowercase().chars() {
        if c.is_ascii_digit() && digits.len() < 38 {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            // El texto de antes desempata primero; luego, el número.
            out.push((0, std::mem::take(&mut text)));
            out.push((digits.parse().unwrap_or(0), String::new()));
            digits.clear();
        }
        text.push(c);
    }
    out.push((0, text));
    out.push((digits.parse().unwrap_or(0), String::new()));
    out
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 { format!("1 elemento {what}") } else { format!("{n} elementos {what}s") }
}

/// Ruta como la escribiría Windows, para mostrarla.
pub fn pretty(path: &str) -> String {
    ultra_path(path, path.trim_matches('/').ends_with(':'))
}

fn ultra_path(path: &str, dir: bool) -> String {
    let mut p = path.trim_matches('/').replace('/', "\\");
    if dir && !p.is_empty() {
        p.push('\\');
    }
    p
}

fn encode(s: &str, unicode: bool) -> Vec<u8> {
    if unicode {
        s.as_bytes().to_vec()
    } else {
        s.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect()
    }
}

fn decode(d: &[u8], unicode: bool) -> String {
    if unicode {
        String::from_utf8_lossy(d).into_owned()
    } else {
        d.iter().map(|b| *b as char).collect()
    }
}

/// Año, mes, día, hora y minuto en UTC.
pub fn civil(ms: u64) -> (i64, u32, u32, u32, u32) {
    let minutes = ms / 60_000;
    // Algoritmo de Howard Hinnant para pasar de días a calendario gregoriano.
    let z = (minutes / 1440) as i64 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + (month <= 2) as i64;
    let day = doy - (153 * mp + 2) / 5 + 1;
    (year, month as u32, day as u32, (minutes / 60 % 24) as u32, (minutes % 60) as u32)
}

fn ultra_date(ms: u64) -> String {
    let (y, m, d, h, min) = civil(ms);
    format!("{m:02}/{d:02}/{y:04} {h:02}:{min:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(join("/", "C:"), "/C:");
        assert_eq!(join("/C:/a", "b"), "/C:/a/b");
        assert_eq!((parent("/C:/a"), parent("/C:"), parent("/")), ("/C:".into(), "/".into(), "/".into()));
        assert_eq!(ultra_path("/C:/a b", false), "C:\\a b");
        assert_eq!((ultra_path("/", true), ultra_path("/C:", true)), ("".into(), "C:\\".into()));
        assert_eq!((pretty("/C:"), pretty("/C:/a")), ("C:\\".into(), "C:\\a".into()));
    }

    #[test]
    fn hostile_names_are_refused() {
        for n in ["", "..", ".", "a/b", "a\\b", "C:", "a:b", "CON", "nul.txt", "COM1", "x.", "a\0b", "lpt9.log"] {
            assert!(!safe_name(n), "{n:?}");
        }
        for n in ["a.txt", ".gitignore", "consola", "año nuevo (2).tar.gz", "COMA", "com10"] {
            assert!(safe_name(n), "{n:?}");
        }
    }

    #[test]
    fn natural_order() {
        let mut v = ["foto 10.jpg", "Foto 2.jpg", "foto.jpg", "año", "foto 2b.jpg", "10", "9"];
        v.sort_by_key(|n| natural(n));
        assert_eq!(v, ["9", "10", "año", "Foto 2.jpg", "foto 2b.jpg", "foto 10.jpg", "foto.jpg"]);
    }

    #[test]
    fn free_names() {
        assert_eq!(free_name("a.txt", |n| n == "a (2).txt"), "a (3).txt");
        assert_eq!(free_name(".env", |_| false), ".env (2)");
    }

    #[test]
    fn dates() {
        assert_eq!(ultra_date(1_704_067_200_000), "01/01/2024 00:00");
        assert_eq!(ultra_date(951_827_640_000), "02/29/2000 12:34");
    }
}
