# RustVNC

Visor VNC para Windows escrito en Rust, con reconexión automática.

## Uso

Abre `rustvnc.exe`, escribe la dirección y pulsa **Conectar**. También desde la
línea de comandos: `rustvnc.exe 192.168.1.50` o `rustvnc.exe equipo:5901`.

- **Reconexión:** si el equipo remoto se reinicia o se cae la red, la sesión
  sigue intentándolo (cada 5 s como mucho) y vuelve sola con la misma contraseña.
  Un apagón sin aviso se detecta en unos 15 s.
- **Pantalla completa:** Ctrl+Alt+Mayús+F. La barra aparece al llevar el ratón
  al centro del borde superior.
- Las contraseñas se cifran con DPAPI para tu usuario de Windows, en
  `%APPDATA%\RustVNC\data`.

El protocolo VNC no cifra la pantalla ni el teclado: fuera de tu red, úsalo a
través de una VPN.

## Compatibilidad

RFB 3.3, 3.7 y 3.8; sin autenticación o con contraseña VNC; Tight (con JPEG),
ZRLE, Hextile, CopyRect y Raw. RealVNC Server necesita tener activada la
autenticación «VNC password». No hay transferencia de archivos.

## Compilar

    cargo build --release                                     # en Windows
    cargo build --release --target x86_64-pc-windows-gnu      # desde Linux, con mingw-w64

## Probar

    cargo test                                                # unidad y reinicios simulados
    cargo test --test real_servers -- --ignored               # TigerVNC, TightVNC y x11vnc

## Estructura

- `src/rfb/`: protocolo. `conn.rs` detecta los cortes.
- `src/session.rs`: estados y política de reconexión.
- `src/input/`: teclado (gancho nativo en Windows).
- `src/ui/`: ventana, inicio y visor.
- `src/store.rs`: conexiones guardadas.
