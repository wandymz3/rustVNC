//! El programa de verdad, con su ventana, y un servidor de mentira que apunta
//! las teclas que le llegan. Necesita un escritorio de Windows: se ejecuta en
//! GitHub Actions. `RUSTVNC_EXE` permite probar otra versión del programa.
#![cfg(windows)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const W: u16 = 1920;
const H: u16 = 1080;

#[derive(Default)]
struct Server {
    keys: Mutex<Vec<(bool, u32)>>,
    /// Manda la pantalla entera sin parar, para tener ocupada la ventana.
    busy: AtomicBool,
}

fn serve(mut c: TcpStream, s: &Server) -> std::io::Result<()> {
    let skip = |c: &mut TcpStream, n: usize| -> std::io::Result<Vec<u8>> {
        let mut b = vec![0; n];
        c.read_exact(&mut b)?;
        Ok(b)
    };
    c.write_all(b"RFB 003.008\n")?;
    skip(&mut c, 12)?;
    c.write_all(&[1, 1])?;
    skip(&mut c, 1)?;
    c.write_all(&[0; 4])?;
    skip(&mut c, 1)?;
    c.write_all(&[W.to_be_bytes(), H.to_be_bytes()].concat())?;
    c.write_all(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0])?;
    c.write_all(&[0, 0, 0, 4])?;
    c.write_all(b"mock")?;
    let (mut first, mut shade) = (true, 60u8);
    loop {
        match skip(&mut c, 1)?[0] {
            0 => drop(skip(&mut c, 19)?),
            2 => {
                let n = skip(&mut c, 3)?;
                skip(&mut c, 4 * u16::from_be_bytes([n[1], n[2]]) as usize)?;
            }
            3 => {
                // Lo no incremental se contesta siempre: así comprueba el
                // visor que el servidor sigue vivo.
                let whole = skip(&mut c, 9)?[0] == 0;
                if whole || first || s.busy.load(Relaxed) {
                    first = false;
                    shade = shade.wrapping_add(9);
                    c.write_all(&[0, 0, 0, 1, 0, 0, 0, 0])?;
                    c.write_all(&[W.to_be_bytes(), H.to_be_bytes()].concat())?;
                    c.write_all(&[0; 4])?;
                    c.write_all(&vec![shade; W as usize * H as usize * 4])?;
                }
            }
            4 => {
                let b = skip(&mut c, 7)?;
                let sym = u32::from_be_bytes(b[3..].try_into().unwrap());
                s.keys.lock().unwrap().push((b[0] != 0, sym));
            }
            5 => drop(skip(&mut c, 5)?),
            6 => {
                let b = skip(&mut c, 7)?;
                let n = i32::from_be_bytes(b[3..].try_into().unwrap());
                skip(&mut c, n.unsigned_abs() as usize)?;
            }
            t => panic!("mensaje {t} inesperado"),
        }
    }
}

fn send(i: INPUT) {
    // SAFETY: un elemento del tamaño indicado.
    unsafe { SendInput(1, &i, size_of::<INPUT>() as i32) };
}

fn key(vk: u16, flags: KEYBD_EVENT_FLAGS) {
    // SAFETY: consulta sin punteros. Una tecla real trae su código físico.
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let ki = KEYBDINPUT {
        wVk: vk,
        wScan: scan,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    };
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    });
    std::thread::sleep(Duration::from_millis(15));
}

fn press(vk: u16) {
    key(vk, 0);
    key(vk, KEYEVENTF_KEYUP);
}

fn click(w: HWND, x: i32, y: i32) {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `r` es un puntero válido.
    unsafe {
        GetWindowRect(w, &mut r);
        SetCursorPos(r.left + x, r.top + y);
    }
    for flags in [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP] {
        std::thread::sleep(Duration::from_millis(100));
        let mi = MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: 0,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        send(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        });
    }
}

fn front(w: HWND) {
    // La tecla Alt es lo que permite traer delante una ventana ajena. En la
    // que ya está delante abriría su menú.
    // SAFETY: consulta sin parámetros.
    if unsafe { GetForegroundWindow() } != w {
        press(VK_MENU);
    }
    // SAFETY: ventana existente.
    unsafe { SetForegroundWindow(w) };
    std::thread::sleep(Duration::from_secs(1));
    // SAFETY: consulta sin parámetros.
    println!("  delante: {}", unsafe { GetForegroundWindow() } == w);
}

fn find(title: &str) -> HWND {
    let t: Vec<u16> = title.encode_utf16().chain([0]).collect();
    // SAFETY: cadena terminada en cero.
    unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) }
}

#[test]
#[ignore]
fn typing_in_the_window() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let s = Arc::new(Server::default());
    let s2 = s.clone();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let s = s2.clone();
            std::thread::spawn(move || println!("  conexión: {:?}", serve(c.unwrap(), &s)));
        }
    });
    let exe = std::env::var("RUSTVNC_EXE").unwrap_or(env!("CARGO_BIN_EXE_rustvnc").into());
    let mut app = std::process::Command::new(&exe)
        .arg(format!("127.0.0.1:{port}"))
        .spawn()
        .unwrap();

    let end = Instant::now() + Duration::from_secs(60);
    let mut w: HWND = null_mut();
    while w.is_null() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(500));
        // SAFETY: consultas sobre la ventana que esté delante.
        unsafe {
            let f = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(f, &mut pid);
            if pid == app.id() {
                w = f;
            }
        }
        if w.is_null() {
            w = find("RustVNC");
        }
    }
    assert!(!w.is_null(), "no aparece la ventana");
    std::thread::sleep(Duration::from_secs(5));

    let mut failed = vec![];
    let mut check = |name: &str| {
        s.keys.lock().unwrap().clear();
        b"HOLA123".iter().for_each(|&k| press(k as u16));
        std::thread::sleep(Duration::from_secs(2));
        let got: String = (s.keys.lock().unwrap().iter())
            .filter(|k| k.0)
            .filter_map(|k| char::from_u32(k.1))
            .collect();
        println!("{name}: {got:?}");
        if got != "hola123" {
            failed.push(name.to_string());
        }
    };
    front(w);
    check("nada más abrir");
    click(w, 550, 450);
    check("tras un clic en la pantalla");
    front(find("Program Manager"));
    front(w);
    check("al volver de otra ventana");
    click(w, 550, 450);
    s.busy.store(true, Relaxed);
    std::thread::sleep(Duration::from_secs(1));
    check("con la pantalla en movimiento");
    check("con la pantalla en movimiento, otra vez");
    s.busy.store(false, Relaxed);
    std::thread::sleep(Duration::from_secs(3));
    check("de nuevo en reposo");

    // Lo que Windows se quedaría: demuestra que manda el gancho y no los
    // eventos de la ventana.
    s.keys.lock().unwrap().clear();
    let chord = |vks: [u16; 2]| {
        key(vks[0], 0);
        press(vks[1]);
        key(vks[0], KEYEVENTF_KEYUP);
        std::thread::sleep(Duration::from_secs(1));
    };
    chord([VK_LMENU, VK_TAB]);
    chord([VK_LWIN, b'R' as u16]);
    let got = std::mem::take(&mut *s.keys.lock().unwrap());
    println!("Alt+Tab, Win+R: {got:x?}");
    let want = [0xffe9, 0xff09, 0xffeb, 'r' as u32]
        .chunks(2)
        .flat_map(|c| [(true, c[0]), (true, c[1]), (false, c[1]), (false, c[0])])
        .collect::<Vec<_>>();
    // SAFETY: consulta sin parámetros.
    let stays = unsafe { GetForegroundWindow() } == w;
    if got != want || !stays {
        failed.push(format!(
            "combinaciones del sistema (sigue delante: {stays})"
        ));
    }
    let _ = app.kill();
    let _ = app.wait();
    assert!(failed.is_empty(), "sin teclado: {failed:?}");
}
