//! Contra TightVNC y UltraVNC de verdad, en Windows. Los prepara
//! `.github/workflows/windows.yml`; aquí se indica el puerto.
#![cfg(windows)]
use rustvnc::active_folder::{Probe, TICK};
use rustvnc::files::{Dest, Event};
use rustvnc::rfb::conn::Out;
use rustvnc::rfb::ext::FileProtocol;
use rustvnc::session::{Config, Policy, Session, State};
use std::fs;
use std::time::{Duration, Instant, UNIX_EPOCH};

fn wait<T>(what: &str, s: &Session, f: impl Fn() -> Option<T>) -> T {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(30) {
        if let Some(r) = f() {
            return r;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("tiempo agotado: {what}; {:?}; {:?}; {:?}", s.state(), s.caps(), s.files.take_events());
}
fn ok(s: &Session, what: &str) -> Event {
    let e = wait(what, s, || s.files.take_events().pop());
    if let Event::Error(e) = e {
        panic!("{what}: {e}");
    }
    e
}
fn list(s: &Session, path: Option<&str>) -> rustvnc::files::Status {
    s.files.open(path.map(Into::into));
    let st = wait("listado", s, || Some(s.files.status()).filter(|s| !s.loading));
    assert_eq!(format!("{:?}", s.files.take_events()), "[]");
    st
}

/// Una ventana de texto en el equipo remoto, manejada solo por VNC: se le da el
/// foco con un clic y se escribe en ella.
fn typing(s: &Session) {
    use rustvnc::input::{from_char, sym};
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
        // SAFETY: ventana estándar cuyo bucle de mensajes corre en este hilo.
        unsafe {
            let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | (ES_MULTILINE | ES_WANTRETURN) as u32;
            let e = CreateWindowExW(
                WS_EX_TOPMOST, w("EDIT").as_ptr(), w("prueba").as_ptr(), style, 100, 100, 500, 300,
                null_mut(), null_mut(), null_mut(), null_mut(),
            );
            SetWindowTextW(e, w("").as_ptr());
            tx.send(e as isize).unwrap();
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    });
    let window = rx.recv().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    for buttons in [0, 1, 0] {
        s.send(Out::Pointer { x: 300, y: 250, buttons });
        std::thread::sleep(Duration::from_millis(200));
    }
    let key = |down, sym| s.send(Out::Key { down, sym });
    let text = "Hola Shiro, ñÑ áéíóúü ÁÉ ¿qué tal? ¡bien! @#€ (1+2)=3 \"C:\\x\" {a|b} fin";
    for c in text.chars() {
        // Como el gancho: Mayús pulsada y la letra ya formada.
        let shift = c.is_uppercase();
        if shift {
            key(true, sym::SHIFT_L);
        }
        key(true, from_char(c));
        key(false, from_char(c));
        if shift {
            key(false, sym::SHIFT_L);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    for k in [sym::RETURN, 'x' as u32, 'y' as u32, sym::BACKSPACE] {
        key(true, k);
        key(false, k);
    }
    std::thread::sleep(Duration::from_secs(2));
    let mut b = [0u16; 512];
    // SAFETY: `b` admite los caracteres indicados.
    let n = unsafe { SendMessageW(window as _, WM_GETTEXT, b.len(), b.as_mut_ptr() as isize) };
    let got = String::from_utf16_lossy(&b[..n as usize]);
    println!("escrito: {got:?}");
    // SAFETY: ventana de este proceso.
    unsafe { ShowWindow(window as _, SW_HIDE) };
    assert_eq!(got, format!("{text}\r\nx"));
}

fn exercise(port: u16, tight: bool) {
    let s = Session::start(
        Config {
            host: "127.0.0.1".into(),
            port,
            password: Some("secreto1".into()),
            quality: Some(8),
            view_only: false,
            auto_reconnect: true,
            policy: Policy::default(),
        },
        || {},
    );
    wait("conexión", &s, || match s.state() {
        State::Connected { .. } => Some(()),
        State::NeedPassword { error } => panic!("contraseña: {error:?}"),
        _ => None,
    });
    wait("imagen", &s, || {
        let f = s.framebuffer().lock().unwrap();
        f.data.chunks(4).any(|p| p[..3] != [0; 3]).then_some(())
    });
    let p = wait("archivos", &s, || s.caps().files());
    println!("{p:?} {:?} pantallas {:?}", s.caps(), s.framebuffer().lock().unwrap().screens);
    assert_eq!(p == FileProtocol::Tight, tight);

    let root = list(&s, Some("/"));
    assert!(root.entries.iter().any(|e| e.name == "C:" && e.dir), "{root:?}");
    let desk = list(&s, None);
    println!("escritorio: {}", desk.path);
    assert!(desk.path.ends_with("Desktop"), "{}", desk.path);

    let base = std::env::temp_dir().join(format!("rustvnc-real-{port}"));
    let _ = fs::remove_dir_all(&base);
    let (src, dst) = (base.join("origen"), base.join("destino"));
    fs::create_dir_all(src.join("carpeta ñ/dentro")).unwrap();
    fs::create_dir_all(&dst).unwrap();
    let big: Vec<u8> = (0..20_000_000u32).map(|i| (i.wrapping_mul(i) >> 9) as u8).collect();
    fs::write(src.join("carpeta ñ/dentro/grande.bin"), &big).unwrap();
    fs::write(src.join("carpeta ñ/vacío.txt"), "").unwrap();
    let day = fs::File::create(src.join("fecha.txt")).unwrap();
    day.set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_020)).unwrap();
    drop(day);

    // Ruta larga y con «ñ», escrita como la vería el servidor.
    let long = fs::canonicalize(&dst).unwrap().display().to_string();
    let remote = format!("/{}", long.trim_start_matches(r"\\?\").replace('\\', "/"));
    let t = Instant::now();
    s.files.upload(vec![src.join("carpeta ñ"), src.join("fecha.txt")], Some(remote.clone()));
    ok(&s, "subir");
    println!("subida: {:?}", t.elapsed());
    assert!(fs::read(dst.join("carpeta ñ/dentro/grande.bin")).unwrap() == big);
    assert_eq!(fs::read(dst.join("carpeta ñ/vacío.txt")).unwrap(), b"");
    let m = fs::metadata(dst.join("fecha.txt")).unwrap().modified().unwrap();
    println!("fecha: {:?}", m.duration_since(UNIX_EPOCH));

    let l = list(&s, Some(&remote));
    let e = l.entries.iter().find(|e| e.name == "fecha.txt").unwrap();
    assert_eq!(e.modified / 60_000, 1_600_000_020 / 60, "{e:?}");

    let t = Instant::now();
    s.files.download(vec![(format!("{remote}/carpeta ñ"), true)], Dest::Clipboard);
    let Event::Clipboard(p) = ok(&s, "bajar") else { panic!() };
    println!("bajada: {:?}", t.elapsed());
    assert!(fs::read(p[0].join("dentro/grande.bin")).unwrap() == big);
    arboard::Clipboard::new().unwrap().set().file_list(&p).unwrap();
    assert_eq!(arboard::Clipboard::new().unwrap().get().file_list().unwrap().len(), 1);

    s.files.rename(format!("{remote}/fecha.txt"), format!("{remote}/día.txt"));
    s.files.mkdir(format!("{remote}/nueva"));
    let n = list(&s, Some(&remote)).entries.into_iter().map(|e| e.name).collect::<Vec<_>>();
    assert_eq!(n, ["carpeta ñ", "nueva", "día.txt"]);
    s.files.delete(vec![(format!("{remote}/carpeta ñ"), true), (format!("{remote}/día.txt"), false)]);
    ok(&s, "eliminar");
    assert_eq!(list(&s, Some(&remote)).entries.len(), 1);

    s.cut_text("portapapeles ñ".into());
    let mut got = Err(arboard::Error::ContentNotAvailable);
    for i in 0..10 {
        // Sin mirar a cada momento: solo un programa puede abrirlo a la vez.
        std::thread::sleep(Duration::from_secs(1));
        let mut c = arboard::Clipboard::new().unwrap();
        println!("{i}: archivos {:?}", c.get().file_list());
        got = c.get_text();
        if got.is_ok() {
            break;
        }
        s.cut_text("portapapeles ñ".into());
    }
    assert_eq!(got.unwrap(), "portapapeles ñ");

    // Carpeta abierta en el Explorador del equipo remoto.
    let ask = |what: &str, open: &str| {
        if !open.is_empty() {
            std::process::Command::new("explorer.exe").arg(open).spawn().unwrap();
            std::thread::sleep(Duration::from_secs(4));
        }
        s.take_clipboard();
        let mut p = Probe::start(&s);
        let t = Instant::now();
        let mut texts = vec![];
        let r = loop {
            let c = s.take_clipboard();
            texts.extend(c.clone());
            if let Some(r) = p.poll(&s, c) {
                break r;
            }
            std::thread::sleep(TICK);
        };
        println!("explorador {what}: {r:?} en {:?}; {texts:?}", t.elapsed());
        // Se cierra, para que la siguiente ventana salga delante.
        if !open.is_empty() {
            for (down, sym) in [(true, 0xffe9), (true, 0xffc1), (false, 0xffc1), (false, 0xffe9)] {
                s.send(Out::Key { down, sym });
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        r
    };
    let open = long.trim_start_matches(r"\\?\");
    let want = Some(remote.to_lowercase());
    let got = [ask("carpeta", open), ask("otra vez", open)];
    for (name, open) in
        [("Documents", "shell:Personal"), ("Desktop", "shell:Desktop"), ("Downloads", "shell:Downloads")]
    {
        let dir = ask(name, open);
        assert_eq!(dir, Some(format!("~/{name}")));
        let file = format!("rustvnc-{port}.txt");
        fs::write(src.join(&file), "x").unwrap();
        s.files.upload(vec![src.join(&file)], dir);
        println!("{:?}", ok(&s, "pegar"));
        let home = std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap());
        fs::remove_file(home.join(name).join(&file)).unwrap();
    }
    ask("equipo", "shell:MyComputerFolder");
    ask("nada abierto", "");
    assert!(got.iter().all(|g| g.as_ref().map(|g| g.to_lowercase()) == want), "{got:?} {want:?}");

    if !tight {
        assert!(s.caps().can_block_input());
        for on in [true, false] {
            s.send(Out::BlockInput(on));
            wait("bloqueo", &s, || (s.caps().local_input == Some(!on)).then_some(()));
        }
        println!("bloqueo de entrada: bien");
    }

    typing(&s);

    // El sondeo de vida no debe confundir un escritorio quieto con un corte.
    std::thread::sleep(Duration::from_secs(20));
    assert!(s.is_connected(), "{:?}", s.state());

    // Reinicio del servidor.
    let exe = if tight { "tvnserver.exe" } else { "winvnc.exe" };
    std::process::Command::new("taskkill").args(["/f", "/im", exe]).status().unwrap();
    wait("corte", &s, || (!s.is_connected()).then_some(()));
    let start = std::env::var("RUSTVNC_RESTART").unwrap();
    std::process::Command::new(start).arg("-run").spawn().unwrap();
    wait("reconexión", &s, || s.is_connected().then_some(()));
    wait("archivos otra vez", &s, || s.caps().files());
    list(&s, Some("/C:"));
}

#[test]
#[ignore]
fn tightvnc() {
    exercise(5900, true);
}

#[test]
#[ignore]
fn ultravnc() {
    exercise(5900, false);
}
