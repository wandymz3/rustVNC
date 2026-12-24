#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use eframe::egui;

fn main() {
    let open = std::env::args().nth(1).and_then(|a| rustvnc::store::parse_address(&a).ok());
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustVNC")
            .with_icon(icon.unwrap_or_default())
            .with_inner_size([1100.0, 740.0])
            .with_min_inner_size([560.0, 400.0]),
        ..Default::default()
    };
    let r = eframe::run_native(
        "RustVNC",
        options,
        Box::new(|cc| Ok(Box::new(rustvnc::ui::App::new(cc, open)))),
    );
    if let Err(e) = r {
        fail(&format!(
            "No se pudo abrir la ventana: {e}\n\nRustVNC necesita OpenGL 2.0 o superior. \
             Actualiza el controlador de la tarjeta gráfica."
        ));
    }
}

#[cfg(windows)]
fn fail(msg: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
    let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: cadenas UTF-16 terminadas en cero, vivas durante la llamada.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), w(msg).as_ptr(), w("RustVNC").as_ptr(), MB_ICONERROR)
    };
    std::process::exit(1);
}

#[cfg(not(windows))]
fn fail(msg: &str) {
    eprintln!("{msg}");
    std::process::exit(1);
}
