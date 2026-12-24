//! Reinicios simulados con un servidor VNC mínimo.
use rustvnc::rfb::conn::{Out, Timing};
use rustvnc::rfb::handshake::vnc_auth_response;
use rustvnc::session::{Config, Policy, Session, State};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

const MS: Duration = Duration::from_millis(1);

fn config(port: u16, password: Option<&str>) -> Config {
    Config {
        host: "127.0.0.1".into(),
        port,
        password: password.map(Into::into),
        quality: Some(8),
        view_only: false,
        auto_reconnect: true,
        policy: Policy {
            timing: Timing { connect: 500 * MS, probe_after: 200 * MS, dead_after: 400 * MS },
            first_delay: 50 * MS,
            max_delay: 200 * MS,
            auth_delay: 100 * MS,
            stable_after: 1000 * MS,
        },
    }
}

fn wait(s: &Session, what: &str, f: impl Fn(&State) -> bool) -> State {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(8) {
        let st = s.state();
        if f(&st) {
            return st;
        }
        std::thread::sleep(5 * MS);
    }
    panic!("no se llegó a «{what}»; estado {:?}", s.state());
}
fn connected(s: &Session) {
    wait(s, "conectado", |s| matches!(s, State::Connected { .. }));
}
fn waiting(s: &Session) {
    wait(s, "esperando", |s| matches!(s, State::Waiting { .. }));
}

/// Acepta un visor. Devuelve si la contraseña era la esperada.
fn accept(l: &TcpListener, pw: Option<&str>, size: (u16, u16)) -> (TcpStream, bool) {
    // Un intento que el visor ya abandonó puede seguir en la cola.
    let mut s = loop {
        let mut s = l.accept().unwrap().0;
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        if s.write_all(b"RFB 003.008\n").and_then(|_| s.read_exact(&mut [0; 12])).is_ok() {
            break s;
        }
    };
    s.write_all(&[1, if pw.is_some() { 2 } else { 1 }]).unwrap();
    s.read_exact(&mut [0; 1]).unwrap();
    if let Some(pw) = pw {
        s.write_all(&[7; 16]).unwrap();
        let mut r = [0; 16];
        if s.read_exact(&mut r).is_err() || r != vnc_auth_response(pw, [7; 16]) {
            let _ = s.write_all(b"\0\0\0\x01\0\0\0\x03mal");
            return (s, false);
        }
    }
    s.write_all(&[0; 4]).unwrap();
    s.read_exact(&mut [0; 1]).unwrap();
    s.write_all(&size.0.to_be_bytes()).unwrap();
    s.write_all(&size.1.to_be_bytes()).unwrap();
    s.write_all(&[0; 16]).unwrap();
    s.write_all(b"\0\0\0\x02pc").unwrap();
    (s, true)
}

fn listen() -> (TcpListener, u16) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let p = l.local_addr().unwrap().port();
    (l, p)
}

/// Contesta a cada petición no incremental con un píxel, hasta que se corte.
fn answer_probes(mut s: TcpStream, during: Duration) {
    s.set_read_timeout(Some(20 * MS)).unwrap();
    let t = Instant::now();
    let mut b = [0; 4096];
    while t.elapsed() < during {
        if matches!(s.read(&mut b), Ok(n) if n > 0) {
            s.write_all(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 1, 2, 3, 0]).unwrap();
        }
    }
    // Apagón: el socket sigue abierto pero nadie contesta.
    std::thread::sleep(Duration::from_secs(3));
}

#[test]
fn comes_back_after_server_restart_with_new_resolution() {
    let (l, port) = listen();
    let s = Session::start(config(port, Some("clave")), || {});
    let (c, ok) = accept(&l, Some("clave"), (64, 48));
    assert!(ok);
    connected(&s);
    drop(c);
    drop(l); // el equipo se apaga: puerto cerrado
    waiting(&s);
    s.send(Out::Key { down: true, sym: 0x61 }); // no debe llegar tras reconectar
    std::thread::sleep(500 * MS);
    let l = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let (mut c, ok) = accept(&l, Some("clave"), (80, 60));
    assert!(ok, "debe reutilizar la contraseña");
    connected(&s);
    let fb = s.framebuffer().lock().unwrap();
    assert_eq!((fb.w, fb.h), (80, 60));
    drop(fb);
    let mut got = vec![0; 4096];
    std::thread::sleep(100 * MS);
    let n = c.read(&mut got).unwrap();
    assert!(!got[..n].windows(8).any(|w| w == [4, 1, 0, 0, 0, 0, 0, 0x61]));
}

#[test]
fn notices_a_machine_that_vanishes_without_closing() {
    let (l, port) = listen();
    let s = Session::start(config(port, None), || {});
    let (c, _) = accept(&l, None, (8, 8));
    let h = std::thread::spawn(move || answer_probes(c, 1500 * MS));
    connected(&s);
    std::thread::sleep(1200 * MS);
    assert!(s.is_connected(), "un escritorio quieto que contesta no es un corte");
    waiting(&s);
    let _c = accept(&l, None, (8, 8));
    connected(&s);
    drop(s);
    h.join().unwrap();
}

#[test]
fn notices_a_power_cut_right_after_connecting() {
    let (l, port) = listen();
    let s = Session::start(config(port, None), || {});
    let (c, _) = accept(&l, None, (8, 8));
    let h = std::thread::spawn(move || answer_probes(c, 100 * MS));
    connected(&s);
    waiting(&s);
    drop(s);
    h.join().unwrap();
}

#[test]
fn silent_server_that_never_answers_probes_is_left_alone() {
    let (l, port) = listen();
    let s = Session::start(config(port, None), || {});
    let _c = accept(&l, None, (8, 8));
    connected(&s);
    std::thread::sleep(1500 * MS);
    assert!(s.is_connected());
}

#[test]
fn half_booted_server_does_not_hang_the_session() {
    let (l, port) = listen();
    let s = Session::start(config(port, None), || {});
    let mute = l.accept().unwrap(); // acepta pero no saluda
    waiting(&s);
    drop(mute);
    let _c = accept(&l, None, (8, 8));
    connected(&s);
}

#[test]
fn password_is_asked_once_and_tolerates_a_booting_server() {
    let (l, port) = listen();
    let s = Session::start(config(port, None), || {});
    accept(&l, Some("buena"), (8, 8));
    let st = wait(&s, "pide", |s| matches!(s, State::NeedPassword { .. }));
    assert!(matches!(st, State::NeedPassword { error: None }));
    s.password("otra".into());
    assert!(!accept(&l, Some("buena"), (8, 8)).1);
    wait(&s, "error", |s| matches!(s, State::NeedPassword { error: Some(_) }));
    s.password("buena".into());
    let (c, ok) = accept(&l, Some("buena"), (8, 8));
    assert!(ok);
    connected(&s);
    drop(c);
    // Al arrancar, el servidor aún no tiene cargada la contraseña.
    assert!(!accept(&l, Some("sin cargar"), (8, 8)).1);
    waiting(&s);
    let (_c, ok) = accept(&l, Some("buena"), (8, 8));
    assert!(ok);
    connected(&s);
}

#[test]
fn auto_reconnect_can_be_turned_off() {
    let (l, port) = listen();
    let mut c = config(port, None);
    c.auto_reconnect = false;
    let s = Session::start(c, || {});
    drop(accept(&l, None, (8, 8)));
    wait(&s, "parada", |s| matches!(s, State::Down { .. }));
    s.retry_now();
    let _c = accept(&l, None, (8, 8));
    connected(&s);
}
