//! Captura del teclado con un gancho de bajo nivel, como hacen los visores
//! VNC nativos: así llegan al equipo remoto Win, Alt+Tab, Alt+F4, las teclas
//! muertas y AltGr. Solo actúa con la ventana en primer plano y la sesión
//! activa; el resto del tiempo deja pasar todo.
use super::{KeyEvent, compose, from_char, sym};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const RENEW_MS: u32 = 3000;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static GRAB: AtomicBool = AtomicBool::new(true);
/// El gancho instalado.
static CURRENT: AtomicIsize = AtomicIsize::new(0);
static CAPS: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<Option<Hook>> = Mutex::new(None);

struct Hook {
    tx: Sender<KeyEvent>,
    /// Tecla física -> lo que se envió al pulsarla, para soltar lo mismo.
    down: Vec<(u32, u32)>,
    altgr: bool,
    /// Tecla muerta pulsada, a la espera de la letra.
    dead: Option<char>,
}

/// Instala el gancho en un hilo propio (necesita su bucle de mensajes).
pub fn install(wake: impl Fn() + Send + 'static) -> Receiver<KeyEvent> {
    // winit registra el teclado como «raw input», y entonces Windows no llama a
    // los ganchos de un proceso mientras su propia ventana está delante.
    // Solo lo usa para eventos que egui descarta.
    let keyboard =
        RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_REMOVE, hwndTarget: null_mut() };
    // SAFETY: un elemento del tamaño indicado.
    unsafe { RegisterRawInputDevices(&keyboard, 1, size_of::<RAWINPUTDEVICE>() as u32) };

    let (tx, inner) = channel();
    let (out, rx) = channel();
    *STATE.lock().unwrap() = Some(Hook { tx, down: vec![], altgr: false, dead: None });
    // El aviso sale de otro hilo: Windows retira sin decir nada los ganchos
    // que tardan, y despertar a la ventana puede tardar si está ocupada.
    std::thread::spawn(move || {
        while let Ok(k) = inner.recv() {
            if out.send(k).is_err() {
                return;
            }
            wake();
        }
    });
    std::thread::spawn(|| {
        // SAFETY: gancho global estándar; `hook` es una función estática y el
        // hilo atiende mensajes mientras vive el proceso.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            let set = || {
                let module = GetModuleHandleW(std::ptr::null());
                CURRENT.store(SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), module, 0) as isize, Relaxed);
            };
            set();
            // Renovarlo cada poco lo recupera si Windows lo retiró, y lo pone
            // delante de los que hayan instalado otros programas.
            SetTimer(null_mut(), 0, RENEW_MS, None);
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                if m.message == WM_TIMER {
                    // Si ya no existe, falla sin más.
                    UnhookWindowsHookEx(CURRENT.load(Relaxed) as HHOOK);
                    set();
                }
            }
        }
    });
    rx
}

/// Se llama en cada fotograma desde el hilo de la ventana, el único que
/// conoce de forma fiable el estado de Bloq Mayús.
pub fn update(active: bool, grab: bool) {
    // SAFETY: consulta sin punteros.
    CAPS.store(unsafe { GetKeyState(VK_CAPITAL as i32) } & 1 != 0, Relaxed);
    GRAB.store(grab, Relaxed);
    if ACTIVE.swap(active, Relaxed) && !active {
        release_all();
    }
}

/// Deja de capturar y devuelve lo que hay que soltar.
pub fn release() -> Vec<KeyEvent> {
    ACTIVE.store(false, Relaxed);
    let mut guard = STATE.lock().unwrap();
    let Some(h) = &mut *guard else { return vec![] };
    h.altgr = false;
    h.dead = None;
    h.down.drain(..).map(|(_, sym)| KeyEvent::Key { down: false, sym }).collect()
}

fn release_all() {
    if let Some(h) = &mut *STATE.lock().unwrap() {
        h.altgr = false;
        h.dead = None;
        for (_, sym) in std::mem::take(&mut h.down) {
            let _ = h.tx.send(KeyEvent::Key { down: false, sym });
        }
    }
}

unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: con `code == HC_ACTION`, `lp` apunta a un KBDLLHOOKSTRUCT válido.
    unsafe {
        if code == HC_ACTION as i32 && ACTIVE.load(Relaxed) {
            let k = &*(lp as *const KBDLLHOOKSTRUCT);
            let up = matches!(wp as u32, WM_KEYUP | WM_SYSKEYUP);
            if in_foreground() {
                if handle(k, up) {
                    return 1;
                }
            } else {
                release_all();
            }
        }
        CallNextHookEx(null_mut(), code, wp, lp)
    }
}

fn in_foreground() -> bool {
    let mut pid = 0;
    // SAFETY: `pid` es un puntero de salida válido.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        pid == GetCurrentProcessId()
    }
}

/// Devuelve `true` si la tecla se queda aquí y no debe llegar a Windows.
fn handle(k: &KBDLLHOOKSTRUCT, up: bool) -> bool {
    let vk = k.vkCode as u16;
    // Estos estados se quedan locales: al remoto le llega ya la letra final.
    if matches!(vk, VK_CAPITAL | VK_NUMLOCK | VK_SCROLL) {
        return false;
    }
    let mut guard = STATE.lock().unwrap();
    let Some(h) = &mut *guard else { return false };
    let ext = k.flags & LLKHF_EXTENDED != 0;
    let id = k.scanCode << 9 | (ext as u32) << 8 | vk as u32;
    let is_mod = matches!(
        vk,
        VK_LSHIFT | VK_RSHIFT | VK_LCONTROL | VK_RCONTROL | VK_LMENU | VK_RMENU
    );
    let grab = GRAB.load(Relaxed);
    let held = |h: &Hook, s: &[u32]| h.down.iter().any(|d| s.contains(&d.1));

    // AltGr llega como un Ctrl izquierdo ficticio seguido de Alt derecho.
    // No se envía: al remoto le mandamos el carácter ya formado.
    if vk == VK_LCONTROL && k.scanCode & 0x200 != 0 {
        h.altgr = !up;
        return grab;
    }
    if vk == VK_RMENU && (h.altgr || (up && !h.down.iter().any(|d| d.0 == id))) {
        h.altgr = !up;
        return grab;
    }
    if up {
        // Si no la vimos bajar, Windows sí la vio: que también la vea subir.
        let Some(i) = h.down.iter().position(|d| d.0 == id) else { return false };
        let sym = h.down.swap_remove(i).1;
        let _ = h.tx.send(KeyEvent::Key { down: false, sym });
        return grab || !is_mod;
    }
    let ctrl = held(h, &[sym::CTRL_L, sym::CTRL_R]);
    let alt = held(h, &[sym::ALT_L, sym::ALT_R]);
    let shift = held(h, &[sym::SHIFT_L, sym::SHIFT_R]);
    if vk == b'F' as u16 && ctrl && alt && shift {
        let _ = h.tx.send(KeyEvent::ToggleFullscreen);
        return true;
    }
    if !grab
        && (matches!(vk, VK_LWIN | VK_RWIN)
            || (alt && matches!(vk, VK_TAB | VK_ESCAPE | VK_SPACE))
            || (ctrl && vk == VK_ESCAPE))
    {
        return false;
    }
    if let Some(&(_, sym)) = h.down.iter().find(|d| d.0 == id) {
        let _ = h.tx.send(KeyEvent::Key { down: true, sym }); // repetición
    } else if let Some(sym) = named(vk, ext) {
        h.down.push((id, sym));
        let _ = h.tx.send(KeyEvent::Key { down: true, sym });
    } else {
        let syms: Vec<u32> = match characters(k, shift, h.altgr, !ctrl && CAPS.load(Relaxed), layout()) {
            Typed::Dead(d) => match h.dead.replace(d) {
                // Dos muertas seguidas: sale la primera tal cual.
                Some(before) => vec![from_char(before)],
                None => vec![],
            },
            Typed::Text(t) if t.is_empty() => vec![],
            Typed::Text(t) => match h.dead.take() {
                Some(d) => compose(d, &t).chars().map(from_char).collect(),
                None => t.chars().map(from_char).collect(),
            },
        };
        if let Some((&last, before)) = syms.split_last() {
            for &sym in before {
                let _ = h.tx.send(KeyEvent::Key { down: true, sym });
                let _ = h.tx.send(KeyEvent::Key { down: false, sym });
            }
            h.down.push((id, last));
            let _ = h.tx.send(KeyEvent::Key { down: true, sym: last });
        }
    }
    grab || !is_mod
}

/// Distribución de teclado de la ventana activa.
fn layout() -> HKL {
    // SAFETY: consultas sin punteros de salida.
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), null_mut())) }
}

#[derive(Debug, PartialEq)]
enum Typed {
    Text(String),
    Dead(char),
}

/// Lo que produce la tecla con la distribución activa. No toca el estado de
/// teclas muertas de Windows; la composición la hace `compose`.
fn characters(k: &KBDLLHOOKSTRUCT, shift: bool, altgr: bool, caps: bool, layout: HKL) -> Typed {
    let mut st = [0u8; 256];
    let mut set = |vk: u16| st[vk as usize] = 0x80;
    if shift {
        set(VK_SHIFT);
    }
    if altgr {
        set(VK_CONTROL);
        set(VK_MENU);
    }
    st[VK_CAPITAL as usize] = caps as u8;
    // Texto inyectado (teclado táctil, dictado, gestores de contraseñas).
    if k.vkCode as u16 == VK_PACKET {
        return Typed::Text(char::from_u32(k.scanCode).into_iter().collect());
    }
    const NO_STATE: u32 = 4;
    let mut buf = [0u16; 8];
    // SAFETY: búferes del tamaño que se declara.
    let n = unsafe {
        ToUnicodeEx(k.vkCode, k.scanCode, st.as_ptr(), buf.as_mut_ptr(), 8, NO_STATE, layout)
    };
    if n == 0 && altgr {
        return characters(k, shift, false, caps, layout);
    }
    if n < 0 {
        return match char::from_u32(buf[0] as u32) {
            Some(c) if !c.is_control() => Typed::Dead(c),
            _ => Typed::Text(String::new()),
        };
    }
    let text = String::from_utf16_lossy(&buf[..n as usize]);
    Typed::Text(text.chars().filter(|c| !c.is_control()).collect())
}

fn named(vk: u16, ext: bool) -> Option<u32> {
    Some(match vk {
        VK_BACK => sym::BACKSPACE,
        VK_TAB => sym::TAB,
        VK_RETURN if ext => 0xff8d,
        VK_RETURN => sym::RETURN,
        VK_ESCAPE => sym::ESCAPE,
        VK_PAUSE => 0xff13,
        VK_CANCEL => 0xff6b,
        VK_SNAPSHOT => 0xff61,
        VK_INSERT => 0xff63,
        VK_DELETE => sym::DELETE,
        VK_HOME => 0xff50,
        VK_LEFT => 0xff51,
        VK_UP => 0xff52,
        VK_RIGHT => 0xff53,
        VK_DOWN => 0xff54,
        VK_PRIOR => 0xff55,
        VK_NEXT => 0xff56,
        VK_END => 0xff57,
        VK_CLEAR => 0xff0b,
        VK_APPS => 0xff67,
        VK_LSHIFT => sym::SHIFT_L,
        VK_RSHIFT => sym::SHIFT_R,
        VK_LCONTROL => sym::CTRL_L,
        VK_RCONTROL => sym::CTRL_R,
        VK_LMENU => sym::ALT_L,
        VK_RMENU => sym::ALT_R,
        VK_LWIN => sym::SUPER_L,
        VK_RWIN => sym::SUPER_R,
        VK_NUMPAD0..=VK_NUMPAD9 => 0xffb0 + (vk - VK_NUMPAD0) as u32,
        VK_MULTIPLY => 0xffaa,
        VK_ADD => 0xffab,
        VK_SUBTRACT => 0xffad,
        VK_DIVIDE => 0xffaf,
        VK_F1..=VK_F24 => sym::F1 + (vk - VK_F1) as u32,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spanish_layout() {
        let id: Vec<u16> = "0000040A\0".encode_utf16().collect();
        // SAFETY: cadena terminada en cero.
        let es = unsafe { LoadKeyboardLayoutW(id.as_ptr(), KLF_NOTELLSHELL) };
        assert!(!es.is_null());
        let press = |vk: u16, shift, altgr| {
            // SAFETY: consulta sin punteros.
            let scan = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, es) };
            let k = KBDLLHOOKSTRUCT { vkCode: vk as u32, scanCode: scan, flags: 0, time: 0, dwExtraInfo: 0 };
            characters(&k, shift, altgr, false, es)
        };
        let text = |s: &str| Typed::Text(s.into());
        assert_eq!(press(VK_OEM_3, false, false), text("ñ"));
        assert_eq!(press(VK_OEM_3, true, false), text("Ñ"));
        assert_eq!(press(b'2' as u16, false, true), text("@"));
        assert_eq!(press(b'E' as u16, false, true), text("€"));
        assert_eq!(press(VK_OEM_7, false, false), Typed::Dead('´'));
        // La tecla muerta no debe quedarse guardada dentro de Windows.
        assert_eq!(press(b'A' as u16, false, false), text("a"));
        assert_eq!(press(VK_OEM_7, true, false), Typed::Dead('¨'));
        assert_eq!(press(VK_OEM_1, false, false), Typed::Dead('`'));
        assert_eq!(press(b'A' as u16, true, false), text("A"));
    }

    /// El gancho de verdad, con teclas inyectadas en una ventana propia.
    /// Necesita un escritorio: se ejecuta en GitHub Actions.
    #[test]
    #[ignore]
    fn hook_survives_being_removed() {
        use std::time::{Duration, Instant};
        // SAFETY: ventana estándar, usada solo desde este hilo.
        let pump = |t: Duration| unsafe {
            let end = Instant::now() + t;
            let mut m: MSG = std::mem::zeroed();
            while Instant::now() < end {
                while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let press = |vk: u16| {
            for flags in [0, KEYEVENTF_KEYUP] {
                let ki = KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 };
                let i = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } };
                // SAFETY: un elemento del tamaño indicado.
                unsafe { SendInput(1, &i, size_of::<INPUT>() as i32) };
            }
        };
        let class: Vec<u16> = "EDIT\0".encode_utf16().collect();
        press(VK_MENU);
        // SAFETY: clase del sistema y cadenas terminadas en cero. La tecla Alt
        // es lo que permite a un proceso traer su ventana delante.
        unsafe {
            let w = CreateWindowExW(
                WS_EX_TOPMOST, class.as_ptr(), class.as_ptr(), WS_POPUP | WS_VISIBLE,
                50, 50, 400, 300, null_mut(), null_mut(), null_mut(), null_mut(),
            );
            assert!(!w.is_null());
            SetForegroundWindow(w);
        }
        pump(Duration::from_millis(500));
        assert!(in_foreground(), "la ventana de prueba no está delante");

        // Una ventana atascada no debe frenar el gancho.
        let rx = install(|| std::thread::sleep(Duration::from_millis(400)));
        update(true, true);
        pump(Duration::from_millis(300));
        let got = || rx.try_iter().filter(|k| matches!(k, KeyEvent::Key { down: true, .. })).count();
        let t = Instant::now();
        (0..20).for_each(|_| press(b'A' as u16));
        println!("20 pulsaciones: {:?}", t.elapsed());
        assert!(t.elapsed() < Duration::from_secs(1), "el gancho tarda");
        pump(Duration::from_secs(18));
        assert_eq!(got(), 20);

        // Igual que lo retira Windows: por detrás y sin avisar.
        // SAFETY: identificador devuelto por SetWindowsHookExW.
        unsafe { UnhookWindowsHookEx(CURRENT.load(Relaxed) as HHOOK) };
        pump(Duration::from_millis(RENEW_MS as u64 + 500));
        press(b'B' as u16);
        pump(Duration::from_secs(1));
        assert_eq!(got(), 1, "el gancho no volvió");
        update(false, true);
    }
}
