//! Transferencia de archivos contra dos servidores mínimos, uno que habla como
//! TightVNC y otro como UltraVNC, que guardan en una carpeta real.
use rustvnc::files::{Conflict, Dest, Event};
use rustvnc::rfb::conn::Out;
use rustvnc::session::{Config, Policy, Session};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

struct Net(TcpStream);
impl Net {
    fn get<const N: usize>(&mut self) -> Option<[u8; N]> {
        let mut b = [0; N];
        self.0.read_exact(&mut b).ok()?;
        Some(b)
    }
    fn vec(&mut self, n: usize) -> Vec<u8> {
        let mut b = vec![0; n];
        self.0.read_exact(&mut b).unwrap();
        b
    }
    fn u32(&mut self) -> u32 {
        u32::from_be_bytes(self.get().unwrap())
    }
    fn u64(&mut self) -> u64 {
        u64::from_be_bytes(self.get().unwrap())
    }
    fn text(&mut self) -> String {
        let n = self.u32() as usize;
        String::from_utf8(self.vec(n)).unwrap()
    }
    fn put(&mut self, parts: &[&[u8]]) {
        let _ = self.0.write_all(&parts.concat());
    }
}

fn accept(l: &TcpListener, caps: &[u32]) -> Net {
    let mut s = Net(l.accept().unwrap().0);
    s.put(&[b"RFB 003.008\n"]);
    s.get::<12>();
    s.put(&[&[1, if caps.is_empty() { 1 } else { 16 }]]);
    s.get::<1>();
    if !caps.is_empty() {
        s.put(&[&[0; 8]]);
    }
    s.put(&[&[0; 4]]);
    s.get::<1>();
    s.put(&[&[0, 8, 0, 8], &[0; 16], &[0, 0, 0, 2], b"pc"]);
    if !caps.is_empty() {
        s.put(&[&[0, 0], &(caps.len() as u16).to_be_bytes(), &[0; 4]]);
        for c in caps {
            s.put(&[&c.to_be_bytes(), &[0; 12]]);
        }
    }
    s
}

/// Atiende un mensaje normal del visor. Devuelve su tipo si no lo conoce.
fn common(s: &mut Net) -> Option<u8> {
    loop {
        match s.get::<1>()?[0] {
            0 => drop(s.vec(19)),
            2 => {
                let [_, a, b] = s.get()?;
                s.vec(u16::from_be_bytes([a, b]) as usize * 4);
            }
            3 => {
                let r: [u8; 9] = s.get()?;
                if r[0] == 0 {
                    s.put(&[&[0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 1, 2, 3, 0]]);
                }
            }
            4 => drop(s.vec(7)),
            5 => drop(s.vec(5)),
            t => return Some(t),
        }
    }
}

fn millis(p: &Path) -> u64 {
    let m = fs::metadata(p).unwrap().modified().unwrap();
    m.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn tight(root: PathBuf, l: TcpListener) {
    let codes = [2, 6, 8, 0xA, 0xC, 0xE, 0x11, 0x13, 0x15].map(|c| 0xFC000100u32 + c);
    let mut s = accept(&l, &codes);
    let real = |p: &str| root.join(p.trim_start_matches("/C:").trim_start_matches('/'));
    let (mut up, mut down): (Option<(PathBuf, fs::File)>, Option<fs::File>) = (None, None);
    while let Some(t) = common(&mut s) {
        assert_eq!(t, 0xFC);
        let [_, _, c] = s.get().unwrap();
        let reply = |s: &mut Net, r: std::io::Result<()>| match r {
            Ok(()) => s.put(&[&(0xFC000101 + c as u32).to_be_bytes()]),
            Err(e) => {
                let e = e.to_string();
                s.put(&[&0xFC000119u32.to_be_bytes(), &(e.len() as u32).to_be_bytes(), e.as_bytes()]);
            }
        };
        match c {
            2 => {
                s.vec(1);
                let path = s.text();
                let Ok(d) = fs::read_dir(real(&path)) else {
                    reply(&mut s, Err(std::io::Error::other("no existe")));
                    continue;
                };
                let (mut b, mut n) = (vec![], 0u32);
                for e in d.flatten() {
                    let m = e.metadata().unwrap();
                    b.extend(m.len().to_be_bytes());
                    b.extend(millis(&e.path()).to_be_bytes());
                    b.extend((m.is_dir() as u16).to_be_bytes());
                    let name = e.file_name().into_string().unwrap();
                    b.extend((name.len() as u32).to_be_bytes());
                    b.extend(name.as_bytes());
                    n += 1;
                }
                let len = (b.len() as u32 + 4).to_be_bytes();
                s.put(&[&0xFC000103u32.to_be_bytes(), &[0], &len, &len, &n.to_be_bytes(), &b]);
            }
            6 => {
                let p = real(&s.text());
                s.vec(9);
                let r = fs::File::create(&p);
                let ok = r.map(|f| up = Some((p, f)));
                reply(&mut s, ok);
            }
            8 => {
                s.vec(5);
                let n = s.u32() as usize;
                let d = s.vec(n);
                reply(&mut s, up.as_mut().unwrap().1.write_all(&d));
            }
            0xA => {
                s.vec(2);
                let t = s.u64();
                let (_, f) = up.take().unwrap();
                reply(&mut s, f.set_modified(UNIX_EPOCH + Duration::from_millis(t)));
            }
            0xC => {
                let p = real(&s.text());
                s.vec(8);
                let r = fs::File::open(p).map(|f| down = Some(f));
                reply(&mut s, r);
            }
            0xE => {
                s.vec(1);
                let mut b = vec![0; s.u32() as usize];
                match &mut down {
                    None => reply(&mut s, Err(std::io::Error::other("no hay descarga"))),
                    Some(f) => match f.read(&mut b).unwrap() {
                        0 => {
                            down = None;
                            s.put(&[&0xFC000110u32.to_be_bytes(), &[0; 9]]);
                        }
                        n => {
                            let len = (n as u32).to_be_bytes();
                            s.put(&[&0xFC00010Fu32.to_be_bytes(), &[0], &len, &len, &b[..n]]);
                        }
                    },
                }
            }
            0x11 => {
                let p = real(&s.text());
                reply(&mut s, fs::create_dir(p));
            }
            0x13 => {
                let p = real(&s.text());
                let r = if p.is_dir() { fs::remove_dir(p) } else { fs::remove_file(p) };
                reply(&mut s, r);
            }
            0x15 => {
                let (a, b) = (real(&s.text()), real(&s.text()));
                let r = if b.exists() { Err(std::io::Error::other("existe")) } else { fs::rename(a, b) };
                reply(&mut s, r);
            }
            c => panic!("código {c:#x}"),
        }
    }
}

fn ultra(root: PathBuf, l: TcpListener) {
    const BLOCK: usize = 32768;
    let mut s = accept(&l, &[]);
    let msg = |kind: u8, param: u16, size: u32, d: &[u8]| {
        [&[7, kind], &param.to_le_bytes()[..], &size.to_be_bytes(), &(d.len() as u32).to_be_bytes(), d].concat()
    };
    s.put(&[&msg(17, 4, BLOCK as u32, &[]), &[252, 3, 0, 0]]);
    let real = |p: &str| {
        assert!(p.starts_with("C:"), "{p}");
        root.join(p[2..].trim_matches('\\').replace('\\', "/"))
    };
    let mut up: Option<(PathBuf, fs::File)> = None;
    let mut down: Option<fs::File> = None;
    while let Some(t) = common(&mut s) {
        assert_eq!(t, 7);
        let [kind, p0, p1] = s.get().unwrap();
        let (param, size, len) = (u16::from_le_bytes([p0, p1]), s.u32(), s.u32() as usize);
        let data = s.vec(len);
        let text = String::from_utf8_lossy(&data).into_owned();
        match kind {
            7 if up.is_some() => up = None,
            7 => s.put(&[&msg(14, 0, 1, &[])]),
            1 if param == 2 => s.put(&[&msg(2, 3, 0, b"C:l\0D:c\0\0")]),
            1 => {
                assert_eq!(param, 0x8001);
                let path = if text == "[ Desktop ]" { "C:\\".into() } else { text };
                let Ok(d) = fs::read_dir(real(&path)) else {
                    s.put(&[&msg(2, 18, 0, &[])]);
                    continue;
                };
                s.put(&[&msg(2, 0x8001, 0, path.as_bytes())]);
                for e in d.flatten() {
                    let m = e.metadata().unwrap();
                    let mut b = vec![0u8; 44];
                    b[0] = if m.is_dir() { 0x10 } else { 0x20 };
                    b[20..28].copy_from_slice(&((millis(&e.path()) + 11_644_473_600_000) * 10_000).to_le_bytes());
                    b[32..36].copy_from_slice(&(m.len() as u32).to_le_bytes());
                    let n = e.file_name().into_string().unwrap();
                    b.extend(n.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
                    s.put(&[&msg(2, if m.is_dir() { 0x8001 } else { 0x8002 }, 0, &b)]);
                }
                s.put(&[&msg(2, 0, 0, &[])]);
            }
            8 => {
                s.vec(4);
                let (name, date) = text.rsplit_once(',').unwrap();
                assert_eq!(date.len(), 16);
                let p = real(name);
                match fs::File::create(&p) {
                    Ok(f) => {
                        up = Some((p, f));
                        s.put(&[&msg(12, 0, 0, b"sumas"), &msg(9, 0, 0, name.as_bytes())]);
                    }
                    Err(_) => s.put(&[&msg(9, 0, u32::MAX, name.as_bytes())]),
                }
            }
            5 => {
                assert!(len <= BLOCK && size == 0);
                up.as_mut().unwrap().1.write_all(&data).unwrap();
            }
            6 => up = None,
            3 => match fs::File::open(real(&text)) {
                Ok(f) => {
                    let n = f.metadata().unwrap().len() as u32;
                    down = Some(f);
                    s.put(&[&msg(4, 0, n, &data), &[0; 4]]);
                }
                Err(_) => s.put(&[&msg(4, 0, u32::MAX, &data), &[255; 4]]),
            },
            4 => {
                let mut f = down.take().unwrap();
                let mut b = vec![0; BLOCK];
                loop {
                    let n = f.read(&mut b).unwrap();
                    if n == 0 {
                        break;
                    }
                    s.put(&[&msg(5, 0, 0, &b[..n])]);
                }
                s.put(&[&msg(6, 0, 0, &[])]);
            }
            10 => {
                let ok = match param {
                    1 => fs::create_dir(real(&text)),
                    4 if real(&text).is_dir() => fs::remove_dir(real(&text)),
                    4 => fs::remove_file(real(&text)),
                    5 => {
                        let (a, b) = text.split_once('*').unwrap();
                        fs::rename(real(a), real(b))
                    }
                    p => panic!("orden {p}"),
                };
                s.put(&[&msg(11, 0, if ok.is_ok() { 0 } else { u32::MAX }, &data)]);
            }
            k => panic!("mensaje {k}"),
        }
    }
}

fn wait<T>(what: &str, f: impl Fn() -> Option<T>) -> T {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(15) {
        if let Some(r) = f() {
            return r;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("tiempo agotado: {what}");
}
fn event(s: &Session) -> Event {
    wait("evento", || s.files.take_events().pop())
}
fn names(s: &Session, path: &str) -> Vec<String> {
    s.files.open(Some(path.into()));
    let st = wait("listado", || {
        let st = s.files.status();
        (!st.loading && st.path == path).then_some(st)
    });
    st.entries.into_iter().map(|e| e.name).collect()
}

fn exercise(name: &str, server: fn(PathBuf, TcpListener)) {
    let base = std::env::temp_dir().join(format!("rustvnc-{name}-{}", std::process::id()));
    let (remote, local, back) = (base.join("remoto"), base.join("local"), base.join("vuelta"));
    for d in [&remote, &local, &back] {
        fs::create_dir_all(d).unwrap();
    }
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(i) >> 7) as u8).collect();
    fs::create_dir_all(local.join("carpeta/dentro ñ")).unwrap();
    fs::write(local.join("carpeta/dentro ñ/grande.bin"), &big).unwrap();
    fs::write(local.join("carpeta/vacío.txt"), "").unwrap();
    fs::write(local.join("nota.txt"), "uno").unwrap();
    let old = fs::File::options().write(true).open(local.join("nota.txt")).unwrap();
    old.set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000)).unwrap();

    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let r = remote.clone();
    let h = std::thread::spawn(move || server(r, l));
    let s = Session::start(
        Config {
            host: "127.0.0.1".into(),
            port,
            password: None,
            quality: None,
            view_only: false,
            auto_reconnect: false,
            policy: Policy::default(),
        },
        || {},
    );
    wait("archivos disponibles", || s.caps().files());

    // Subir una carpeta y un archivo.
    let up = vec![local.join("carpeta"), local.join("nota.txt")];
    s.files.upload(up.clone(), Some("/C:".into()));
    assert!(matches!(event(&s), Event::Ok(_)));
    assert_eq!(fs::read(remote.join("carpeta/dentro ñ/grande.bin")).unwrap(), big);
    assert_eq!(fs::read(remote.join("carpeta/vacío.txt")).unwrap(), b"");
    assert_eq!(names(&s, "/C:"), ["carpeta", "nota.txt"]);

    // Lo que ya existe se pregunta.
    fs::write(local.join("nota.txt"), "dos").unwrap();
    for (answer, expect) in [(Conflict::Cancel, "uno"), (Conflict::KeepBoth, "uno"), (Conflict::Replace, "dos")] {
        s.files.upload(vec![local.join("nota.txt")], Some("/C:".into()));
        assert_eq!(wait("pregunta", || s.files.status().conflict), "nota.txt");
        s.files.resolve(answer);
        event(&s);
        assert_eq!(fs::read_to_string(remote.join("nota.txt")).unwrap(), expect);
    }
    assert_eq!(names(&s, "/C:"), ["carpeta", "nota (2).txt", "nota.txt"]);

    // Bajar a una carpeta y al portapapeles.
    s.files.download(vec![("/C:/carpeta".into(), true)], Dest::Folder(back.clone()));
    assert!(matches!(event(&s), Event::Ok(_)));
    assert_eq!(fs::read(back.join("carpeta/dentro ñ/grande.bin")).unwrap(), big);
    s.files.download(vec![("/C:/nota.txt".into(), false)], Dest::Clipboard);
    let Event::Clipboard(p) = event(&s) else { panic!() };
    assert_eq!(fs::read_to_string(&p[0]).unwrap(), "dos");

    // Carpeta nueva, cambio de nombre sin pisar nada, y borrado.
    s.files.mkdir("/C:/nueva".into());
    s.files.rename("/C:/nota.txt".into(), "/C:/nota (2).txt".into());
    assert!(matches!(event(&s), Event::Error(e) if e.contains("Ya existe")));
    s.files.rename("/C:/nota.txt".into(), "/C:/ñ.txt".into());
    assert_eq!(names(&s, "/C:"), ["carpeta", "nueva", "nota (2).txt", "ñ.txt"]);
    s.files.delete(vec![("/C:/carpeta".into(), true), ("/C:/nueva".into(), true)]);
    assert!(matches!(event(&s), Event::Ok(_)));
    assert_eq!(names(&s, "/C:"), ["nota (2).txt", "ñ.txt"]);
    s.files.open(Some("/C:/no existe".into()));
    assert!(matches!(event(&s), Event::Error(_)));
    s.files.download(vec![("/C:/fantasma".into(), false)], Dest::Folder(back.clone()));
    assert!(matches!(event(&s), Event::Error(_)));

    // Cancelar a medias no deja restos y la sesión sigue útil.
    let huge = local.join("enorme.bin");
    fs::File::create(&huge).unwrap().set_len(400_000_000).unwrap();
    s.files.upload(vec![huge], Some("/C:".into()));
    wait("avance", || s.files.status().progress.filter(|p| p.done > 0));
    s.files.cancel();
    assert!(matches!(event(&s), Event::Error(e) if e == "Cancelado"));
    s.send(Out::Key { down: true, sym: 0x61 });
    assert!(s.is_connected());
    if name == "tight" {
        assert_eq!(names(&s, "/C:"), ["nota (2).txt", "ñ.txt"]);
        // Dos usuarios: «ana» tiene la sesión en marcha, aunque la carpeta de
        // «principal» sea la más reciente.
        let put = |f: &str| {
            std::thread::sleep(Duration::from_millis(20));
            let f = remote.join("Users").join(f);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, "").unwrap();
        };
        put("principal/Desktop/a.lnk");
        put("principal/AppData/Local/Temp/a");
        put("ana/Desktop/viejo.lnk");
        put("ana/OneDrive/Escritorio/nuevo.lnk");
        put("ana/AppData/Local/Temp/a");
        put("principal/otro");
        s.files.open(None);
        let path = wait("escritorio", || Some(s.files.status()).filter(|s| !s.loading)).path;
        assert_eq!(path, "/C:/Users/ana/OneDrive/Escritorio");
        put("ana/Documents/carta.txt");
        s.files.upload(vec![local.join("nota.txt")], Some("~/Documents".into()));
        assert!(matches!(event(&s), Event::Ok(_)));
        assert!(remote.join("Users/ana/Documents/nota.txt").exists());
    }
    drop(s);
    h.join().unwrap();
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn tightvnc_files() {
    exercise("tight", tight);
}

#[test]
fn ultravnc_files() {
    exercise("ultra", ultra);
}

#[test]
fn server_without_files_says_so() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let mut s = accept(&l, &[]);
        while common(&mut s).is_some() {}
    });
    let s = Session::start(
        Config {
            host: "127.0.0.1".into(),
            port,
            password: None,
            quality: None,
            view_only: false,
            auto_reconnect: false,
            policy: Policy::default(),
        },
        || {},
    );
    wait("conexión", || s.is_connected().then_some(()));
    assert!(s.caps().files().is_none());
    s.files.open(None);
    assert!(matches!(event(&s), Event::Error(_)));
    drop(s);
    h.join().unwrap();
}
