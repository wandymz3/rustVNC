//! Capturas y grabaciones de la pantalla remota.
use crate::rfb::Rect;
use crate::rfb::framebuffer::Framebuffer;
use std::path::PathBuf;

/// Imagen RGBA opaca.
pub struct Shot {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

impl Shot {
    pub fn take(fb: &Framebuffer, area: Rect) -> Option<Self> {
        let a = clip(area, fb.w, fb.h);
        (a.w > 0 && a.h > 0).then(|| Self { w: a.w, h: a.h, rgba: fb.region(a) })
    }

    pub fn save(&self, connection: &str) -> Result<PathBuf, String> {
        let dirs = directories::UserDirs::new();
        let to = target(dirs.as_ref().and_then(|d| d.picture_dir()), connection, "png")?;
        let go = || -> Result<(), png::EncodingError> {
            let f = std::io::BufWriter::new(std::fs::File::create(&to)?);
            let mut e = png::Encoder::new(f, self.w as u32, self.h as u32);
            e.set_color(png::ColorType::Rgba);
            let mut w = e.write_header()?;
            w.write_image_data(&self.rgba)?;
            w.finish()
        };
        go().map_err(|e| format!("No se pudo guardar la captura: {e}"))?;
        Ok(to)
    }
}

/// La parte de `a` que cae dentro de una imagen de `w`×`h`.
fn clip(a: Rect, w: usize, h: usize) -> Rect {
    let (x, y) = (a.x.min(w), a.y.min(h));
    Rect { x, y, w: a.w.min(w - x), h: a.h.min(h - y) }
}

/// `carpeta/RustVNC/<conexión> 2026-12-30 18.44.05.ext`, sin pisar otro archivo.
fn target(base: Option<&std::path::Path>, connection: &str, ext: &str) -> Result<PathBuf, String> {
    let dir = match std::env::var_os("RUSTVNC_CAPTURES") {
        Some(d) => PathBuf::from(d),
        None => base.ok_or("No se encuentra tu carpeta de imágenes o vídeos")?.join("RustVNC"),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("No se pudo crear {}: {e}", dir.display()))?;
    let name = format!("{} {}", file_name(connection), now());
    let free = |n: u32| {
        let extra = if n == 0 { String::new() } else { format!(" ({n})") };
        dir.join(format!("{name}{extra}.{ext}"))
    };
    Ok((0..).map(free).find(|p| !p.exists()).unwrap())
}

fn file_name(s: &str) -> String {
    let ok = |c: char| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '-' } else { c };
    let s: String = s.trim().chars().take(60).map(ok).collect();
    if s.is_empty() { "RustVNC".into() } else { s }
}

#[cfg(windows)]
fn now() -> String {
    // SAFETY: `t` es un puntero de salida válido.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    let (d, h) = ((t.wYear, t.wMonth, t.wDay), (t.wHour, t.wMinute, t.wSecond));
    format!("{}-{:02}-{:02} {:02}.{:02}.{:02}", d.0, d.1, d.2, h.0, h.1, h.2)
}

#[cfg(not(windows))]
fn now() -> String {
    // SAFETY: punteros válidos; `localtime_r` rellena `t`.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        libc::localtime_r(&libc::time(std::ptr::null_mut()), &mut t);
        t
    };
    let (y, m) = (t.tm_year + 1900, t.tm_mon + 1);
    format!("{y}-{m:02}-{:02} {:02}.{:02}.{:02}", t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec)
}

/// La grabación usa el codificador H.264 de Windows.
pub const CAN_RECORD: bool = cfg!(windows);

#[cfg(windows)]
pub use record::Recorder;

#[cfg(not(windows))]
pub struct Recorder(std::convert::Infallible);

#[cfg(not(windows))]
impl Recorder {
    pub fn start(_: crate::session::Screen, _: Rect, _: &str) -> Result<Self, String> {
        Err("Solo se puede grabar en Windows".into())
    }
    pub fn seconds(&self) -> u64 {
        match self.0 {}
    }
    pub fn follow(&self, _: Rect, _: (u16, u16)) {}
    pub fn failed(&self) -> bool {
        match self.0 {}
    }
    pub fn stop(self) -> Result<PathBuf, String> {
        match self.0 {}
    }
}

/// Tamaño del vídeo: par, y dentro de lo que admite el codificador. El segundo
/// valor es cuántos píxeles remotos hay en cada uno del vídeo.
#[cfg_attr(not(windows), allow(dead_code))]
fn video_size(w: usize, h: usize) -> (usize, usize, usize) {
    let k = w.div_ceil(4096).max(h.div_ceil(2304)).max(1);
    let even = |n: usize| (n / k).max(64) & !1;
    (even(w), even(h), k)
}

/// Pasa la zona a BGRX, centrada sobre negro, con el cursor encima.
#[cfg_attr(not(windows), allow(dead_code))]
fn frame(fb: &Framebuffer, area: Rect, mouse: (u16, u16), (w, h, k): (usize, usize, usize), out: &mut [u8]) {
    out.fill(0);
    let a = clip(area, fb.w, fb.h);
    let (vw, vh) = ((a.w / k).min(w), (a.h / k).min(h));
    let (left, top) = ((w - vw) / 2, (h - vh) / 2);
    for y in 0..vh {
        let row = ((a.y + y * k) * fb.w + a.x) * 4;
        let src = &fb.data[row..row + a.w * 4];
        let dst = ((top + y) * w + left) * 4;
        let dst = &mut out[dst..dst + vw * 4];
        for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4).step_by(k)) {
            d.copy_from_slice(&[s[2], s[1], s[0], 255]);
        }
    }
    let Some(c) = &fb.cursor else { return };
    for (i, p) in c.rgba.chunks_exact(4).enumerate().filter(|(_, p)| p[3] > 0) {
        let x = (mouse.0 as usize + i % c.w).checked_sub(c.hot_x + a.x);
        let y = (mouse.1 as usize + i / c.w).checked_sub(c.hot_y + a.y);
        let (Some(x), Some(y)) = (x.map(|x| x / k), y.map(|y| y / k)) else { continue };
        if x < vw && y < vh {
            let d = ((top + y) * w + left + x) * 4;
            for (d, s) in out[d..d + 3].iter_mut().zip([p[2], p[1], p[0]]) {
                let v = s as u32 * p[3] as u32 + *d as u32 * (255 - p[3] as u32);
                *d = (v / 255) as u8;
            }
        }
    }
}

#[cfg(windows)]
mod record {
    use super::*;
    use crate::session::Screen;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::{Arc, Mutex, mpsc::sync_channel};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::core::{GUID, HRESULT, Interface, PCWSTR, Result as Win};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    const FPS: u32 = 15;

    pub struct Recorder {
        stop: Arc<AtomicBool>,
        view: Arc<Mutex<(Rect, (u16, u16))>>,
        since: Instant,
        path: PathBuf,
        thread: Option<JoinHandle<Win<()>>>,
    }

    impl Recorder {
        pub fn start(screen: Screen, area: Rect, connection: &str) -> Result<Self, String> {
            let dirs = directories::UserDirs::new();
            let path = target(dirs.as_ref().and_then(|d| d.video_dir()), connection, "mp4")?;
            let size = screen.with(|fb| clip(area, fb.w, fb.h));
            let size = video_size(size.w, size.h);
            let stop = Arc::new(AtomicBool::new(false));
            let view = Arc::new(Mutex::new((area, (0, 0))));
            let (tx, ready) = sync_channel(1);
            let (s, v, p) = (stop.clone(), view.clone(), path.clone());
            let thread = std::thread::spawn(move || {
                let video = match Video::create(&p, size) {
                    Ok(v) => {
                        let _ = tx.send(None);
                        v
                    }
                    Err(e) => {
                        let _ = tx.send(Some(e.message()));
                        return Err(e);
                    }
                };
                run(&screen, &v, &s, video, size)
            });
            if let Ok(Some(e)) = ready.recv() {
                let _ = std::fs::remove_file(path);
                return Err(format!("Windows no pudo empezar a grabar: {e}"));
            }
            Ok(Self { stop, view, since: Instant::now(), path, thread: Some(thread) })
        }

        pub fn seconds(&self) -> u64 {
            self.since.elapsed().as_secs()
        }

        /// Lo que se ve ahora y dónde está el ratón.
        pub fn follow(&self, area: Rect, mouse: (u16, u16)) {
            *self.view.lock().unwrap() = (area, mouse);
        }

        /// Se paró sola: disco lleno, por ejemplo.
        pub fn failed(&self) -> bool {
            self.thread.as_ref().is_some_and(|t| t.is_finished())
        }

        pub fn stop(mut self) -> Result<PathBuf, String> {
            match self.finish() {
                Some(Ok(Ok(()))) => Ok(self.path.clone()),
                Some(Ok(Err(e))) => Err(format!("La grabación se interrumpió: {}", e.message())),
                _ => Err("La grabación se interrumpió".into()),
            }
        }

        fn finish(&mut self) -> Option<std::thread::Result<Win<()>>> {
            self.stop.store(true, Relaxed);
            self.thread.take().map(|t| t.join())
        }
    }

    impl Drop for Recorder {
        fn drop(&mut self) {
            // Sin cerrar bien el archivo, el vídeo no se podría abrir.
            self.finish();
        }
    }

    fn run(
        screen: &Screen,
        view: &Mutex<(Rect, (u16, u16))>,
        stop: &AtomicBool,
        video: Video,
        size: (usize, usize, usize),
    ) -> Win<()> {
        let start = Instant::now();
        let tick = Duration::from_secs(1) / FPS;
        let mut px = vec![0; size.0 * size.1 * 4];
        let mut shown = None;
        let mut last = Duration::ZERO;
        loop {
            let ending = stop.load(Relaxed);
            let t = start.elapsed();
            let (area, mouse) = *view.lock().unwrap();
            let changed = screen.with(|fb| {
                let now = (fb.changes, fb.generation, fb.cursor_generation, area, mouse);
                let new = shown != Some(now);
                if new {
                    frame(fb, area, mouse, size, &mut px);
                    shown = Some(now);
                }
                new
            });
            // Con la imagen quieta basta un fotograma por segundo.
            if changed || ending || t - last >= Duration::from_secs(1) {
                video.write(&px, t)?;
                last = t;
            }
            if ending {
                return video.finish();
            }
            std::thread::sleep(tick.saturating_sub(start.elapsed() - t));
        }
    }

    /// Media Foundation se carga a mano: falta en las ediciones N de Windows, y
    /// enlazado impediría abrir el programa.
    fn function(dll: &str, name: &'static std::ffi::CStr) -> Win<unsafe extern "system" fn() -> isize> {
        let dll: Vec<u16> = dll.encode_utf16().chain([0]).collect();
        // SAFETY: cadenas terminadas en cero.
        let f = unsafe { GetProcAddress(LoadLibraryW(dll.as_ptr()), name.as_ptr().cast()) };
        f.ok_or_else(|| windows::core::Error::new(HRESULT(0x8007007Eu32 as i32), "falta Media Foundation"))
    }

    type Make = unsafe extern "system" fn(*mut *mut core::ffi::c_void) -> HRESULT;
    type MakeBuffer = unsafe extern "system" fn(u32, *mut *mut core::ffi::c_void) -> HRESULT;
    type MakeWriter = unsafe extern "system" fn(
        PCWSTR,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT;
    type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;

    /// Recoge el objeto que devuelve una función de COM.
    fn object<T: Interface>(call: impl FnOnce(*mut *mut core::ffi::c_void) -> HRESULT) -> Win<T> {
        let mut p = std::ptr::null_mut();
        call(&mut p).ok()?;
        // SAFETY: con éxito, `p` es una referencia propia a un `T`.
        Ok(unsafe { T::from_raw(p) })
    }

    struct Video {
        writer: IMFSinkWriter,
        stream: u32,
        sample: Make,
        buffer: MakeBuffer,
    }

    impl Video {
        fn create(path: &std::path::Path, (w, h, _): (usize, usize, usize)) -> Win<Self> {
            use std::os::windows::ffi::OsStrExt;
            let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: cada función se convierte a su firma documentada, y los
            // punteros viven durante las llamadas.
            unsafe {
                use std::mem::transmute;
                windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), 0);
                let startup: Startup = transmute(function("mfplat.dll", c"MFStartup")?);
                let kind: Make = transmute(function("mfplat.dll", c"MFCreateMediaType")?);
                let sample: Make = transmute(function("mfplat.dll", c"MFCreateSample")?);
                let buffer: MakeBuffer = transmute(function("mfplat.dll", c"MFCreateMemoryBuffer")?);
                let make: MakeWriter =
                    transmute(function("mfreadwrite.dll", c"MFCreateSinkWriterFromURL")?);
                startup(MF_VERSION, MFSTARTUP_FULL).ok()?;
                let null = std::ptr::null_mut;
                let writer: IMFSinkWriter =
                    object(|p| make(PCWSTR(path.as_ptr()), null(), null(), p))?;
                let media = |format: &GUID| -> Win<IMFMediaType> {
                    let t: IMFMediaType = object(|p| kind(p))?;
                    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                    t.SetGUID(&MF_MT_SUBTYPE, format)?;
                    t.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
                    t.SetUINT64(&MF_MT_FRAME_RATE, (FPS as u64) << 32 | 1)?;
                    t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
                    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                    Ok(t)
                };
                let out = media(&MFVideoFormat_H264)?;
                // El texto necesita más que un vídeo normal.
                let rate = (w * h * 3).clamp(2_000_000, 20_000_000);
                out.SetUINT32(&MF_MT_AVG_BITRATE, rate as u32)?;
                let stream = writer.AddStream(&out)?;
                let input = media(&MFVideoFormat_RGB32)?;
                // Positivo: la primera fila es la de arriba.
                input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w as u32 * 4)?;
                writer.SetInputMediaType(stream, &input, None)?;
                writer.BeginWriting()?;
                Ok(Self { writer, stream, sample, buffer })
            }
        }

        fn write(&self, px: &[u8], at: Duration) -> Win<()> {
            // SAFETY: el búfer se pide del tamaño de `px` y se copia bloqueado.
            unsafe {
                let b: IMFMediaBuffer = object(|p| (self.buffer)(px.len() as u32, p))?;
                let mut to = std::ptr::null_mut();
                b.Lock(&mut to, None, None)?;
                to.copy_from_nonoverlapping(px.as_ptr(), px.len());
                b.Unlock()?;
                b.SetCurrentLength(px.len() as u32)?;
                let s: IMFSample = object(|p| (self.sample)(p))?;
                s.AddBuffer(&b)?;
                s.SetSampleTime((at.as_nanos() / 100) as i64)?;
                s.SetSampleDuration(10_000_000 / FPS as i64)?;
                self.writer.WriteSample(self.stream, &s)
            }
        }

        fn finish(self) -> Win<()> {
            // SAFETY: última llamada sobre el objeto.
            unsafe { self.writer.Finalize() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rfb::framebuffer::Cursor;

    fn screen(w: usize, h: usize) -> Framebuffer {
        let mut fb = Framebuffer::default();
        fb.resize(w, h).unwrap();
        fb.fill(Rect { x: 0, y: 0, w, h }, [10, 20, 30, 255]).unwrap();
        fb
    }

    #[test]
    fn names_are_valid_files() {
        assert_eq!(file_name(" 10.0.0.1:5901 "), "10.0.0.1-5901");
        assert_eq!(file_name(r"a/b\c?"), "a-b-c-");
        assert_eq!(file_name(""), "RustVNC");
        assert_eq!(now().len(), "2026-12-30 18.44.05".len());
    }

    #[test]
    fn video_sizes_are_even_and_bounded() {
        assert_eq!(video_size(1920, 1080), (1920, 1080, 1));
        assert_eq!(video_size(1367, 769), (1366, 768, 1));
        assert_eq!(video_size(5760, 1080), (2880, 540, 2));
        assert_eq!(video_size(1, 1), (64, 64, 1));
    }

    #[test]
    fn frames_have_cursor_and_survive_a_smaller_screen() {
        let mut fb = screen(100, 80);
        fb.cursor = Some(Cursor { w: 1, h: 2, hot_x: 0, hot_y: 1, rgba: vec![200, 0, 0, 255, 0, 0, 0, 0] });
        let area = Rect { x: 10, y: 10, w: 64, h: 64 };
        let size = video_size(area.w, area.h);
        let mut out = vec![0; size.0 * size.1 * 4];
        let at = |o: &[u8], x: usize, y: usize| o[(y * 64 + x) * 4..][..3].to_vec();
        frame(&fb, area, (12, 14), size, &mut out);
        assert_eq!(at(&out, 0, 0), [30, 20, 10]);
        assert_eq!(at(&out, 2, 3), [0, 0, 200]);
        // El escritorio encoge: centrado y con bordes negros.
        let fb = screen(42, 80);
        frame(&fb, area, (0, 0), size, &mut out);
        assert_eq!((at(&out, 0, 5), at(&out, 32, 5)), (vec![0, 0, 0], vec![30, 20, 10]));
        assert!(Shot::take(&fb, Rect { x: 50, y: 0, w: 9, h: 9 }).is_none());
        assert_eq!(Shot::take(&fb, area).unwrap().rgba.len(), 32 * 64 * 4);
    }

    /// Con el codificador de verdad. Las ediciones de servidor no lo traen
    /// siempre: se ejecuta en GitHub Actions.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn records_a_playable_video() {
        use crate::session::Screen;
        use std::time::Duration;
        let s = Screen::fixed(screen(1280, 720));
        let area = Rect { x: 0, y: 0, w: 1280, h: 720 };
        let r = Recorder::start(s.clone(), area, "prueba").unwrap();
        for i in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            let band = Rect { x: i * 40, y: 0, w: 40, h: 360 };
            s.with(|fb| fb.fill(band, [255, 0, 0, 255]).unwrap());
        }
        let p = r.stop().unwrap();
        println!("video: {} ({} bytes)", p.display(), std::fs::metadata(&p).unwrap().len());
    }
}
