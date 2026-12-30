# RustVNC

Visor VNC para Windows escrito en Rust, con reconexión automática.

## Uso

Abre `rustvnc.exe`, escribe la dirección y pulsa **Conectar**. También desde la
línea de comandos: `rustvnc.exe 192.168.1.50` o `rustvnc.exe equipo:5901`.

- **Reconexión:** si el equipo remoto se reinicia o se cae la red, la sesión
  sigue intentándolo (cada 5 s como mucho) y vuelve sola con la misma contraseña.
  Un apagón sin aviso se detecta en unos 15 s.
- **Encender un equipo apagado (Wake-on-LAN):** en el menú de su tarjeta,
  «Encender y conectar», o «Encender» mientras se reintenta. El equipo debe
  tener activado Wake-on-LAN en su BIOS y en Windows, y estar en tu misma red.
  Su dirección MAC se guarda sola la primera vez que conectas dentro de la red.
- **Buscar en la red:** encuentra los equipos de tu red con VNC en los puertos
  5900 y 5901.
- **Grupos y buscador:** el grupo se pone al editar la conexión; al haber
  alguno, la pantalla de inicio se ordena por grupos plegables.
- **Pantallas:** los botones 1, 2, 3… y «Todas» eligen qué monitor remoto se ve.
  Si el servidor no dice cuántos hay (TightVNC solo manda el escritorio entero),
  el botón del monitor permite dividirlo a mano o marcar una zona con el ratón.
- **Zoom:** alejar, acercar, elegir un porcentaje o ajustar a la ventana. A
  pantalla completa, la imagen se desliza al llevar el ratón al borde.
- **Archivos:** con TightVNC o UltraVNC en el equipo remoto, el botón de la
  carpeta abre sus archivos: subir, bajar, crear carpetas, renombrar y eliminar.
  También se pueden arrastrar archivos a la ventana.
- **Copiar y pegar archivos:** copia en tu equipo y pulsa Ctrl+V en la ventana
  remota: van a la carpeta del Explorador que esté delante allí. Para saber cuál
  es, el visor copia la ruta de su barra de direcciones (Alt+D). Al revés, usa «Copiar» en el panel y pega en tu equipo. El protocolo
  VNC no avisa de los archivos copiados con Ctrl+C en el Explorador remoto.
- **Bloquear la entrada remota:** el candado desactiva el teclado y el ratón de
  quien esté ante el equipo. Solo UltraVNC lo permite desde el visor; en TightVNC
  se activa en la configuración del servidor («No local input during client
  sessions»).
- **Capturar y grabar:** la cámara copia lo que se ve y lo guarda en
  `Imágenes\RustVNC`; el botón de grabar crea un vídeo MP4 sin sonido en
  `Vídeos\RustVNC`. En las ediciones N de Windows, grabar necesita el «Media
  Feature Pack».
- **Versiones nuevas:** al abrirse, el programa pregunta a los Releases de este
  repositorio. Si hay una posterior, «Actualizar» la descarga, sustituye el
  `.exe` y vuelve a abrirlo.
- **Pantalla completa:** Ctrl+Alt+Mayús+F. La barra aparece al llevar el ratón
  al centro del borde superior.
- Las contraseñas se cifran con DPAPI para tu usuario de Windows, en
  `%APPDATA%\RustVNC\data`.

El protocolo VNC no cifra la pantalla ni el teclado: fuera de tu red, úsalo a
través de una VPN.

## Compatibilidad

RFB 3.3, 3.7 y 3.8; sin autenticación o con contraseña VNC; Tight (con JPEG),
ZRLE, Hextile, CopyRect y Raw. RealVNC Server necesita tener activada la
autenticación «VNC password».

| Servidor | Selector de pantalla | Archivos |
|---|---|---|
| TightVNC para Windows | dividiendo la imagen | sí |
| UltraVNC para Windows | sí | sí |
| RealVNC, TigerVNC | si el servidor describe sus monitores; si no, dividiendo la imagen | no |

## Compilar

    cargo build --release                                     # en Windows
    cargo build --release --target x86_64-pc-windows-gnu      # desde Linux, con mingw-w64

## Probar

    cargo test                                                # unidad y reinicios simulados
    cargo test --test real_servers -- --ignored               # TigerVNC, TightVNC y x11vnc

GitHub Actions prueba además contra TightVNC y UltraVNC en Windows
(`.github/workflows/windows.yml`).

## Estructura

- `src/rfb/`: protocolo. `conn.rs` detecta los cortes.
- `src/files.rs`: archivos remotos (TightVNC y UltraVNC).
- `src/lan.rs`: Wake-on-LAN y búsqueda en la red.
- `src/capture.rs`: capturas y vídeo (Media Foundation).
- `src/update.rs`: versiones nuevas.
- `src/session.rs`: estados y política de reconexión.
- `src/input/`: teclado (gancho nativo en Windows).
- `src/ui/`: ventana, inicio y visor.
- `src/store.rs`: conexiones guardadas.

Letra Inter (OFL) e iconos Phosphor (MIT); sus licencias, en `assets/fonts/`.
