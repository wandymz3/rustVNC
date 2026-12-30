//! Teclado a partir de los eventos de egui. Se usa fuera de Windows, y en
//! Windows si falla el gancho; pierde las combinaciones que se queda el sistema.
use super::{KeyEvent, from_char, sym};
use egui::{Event, Key, Modifiers};

#[derive(Default)]
pub struct Keyboard {
    mods: Modifiers,
    down: Vec<(Key, u32)>,
    /// Ya llegó el `Paste` de la V que está pulsada.
    pasted: bool,
}

/// Hay teclas que el gancho de Windows debería haberse quedado: no funciona.
/// `grab`: también se queda Alt+Tab y similares.
pub fn missed_by_hook(events: &[Event], grab: bool) -> bool {
    events.iter().any(|e| match e {
        Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_) | Event::PasteImage(_) => true,
        Event::Key { key, pressed: true, modifiers: m, .. } => {
            let local = (m.alt && matches!(key, Key::Tab | Key::Escape | Key::Space))
                || (m.ctrl && *key == Key::Escape);
            grab || !local
        }
        _ => false,
    })
}

impl Keyboard {
    /// Retira de `events` los de teclado y los traduce.
    pub fn take(&mut self, events: &mut Vec<Event>) -> Vec<KeyEvent> {
        let mut out = vec![];
        events.retain(|e| {
            match e {
                Event::ModifiersChanged(m) => self.sync(*m, &mut out),
                Event::Key { key, pressed, modifiers, .. } => {
                    self.sync(*modifiers, &mut out);
                    self.key(*key, *pressed, *modifiers, &mut out);
                }
                Event::Text(t) => {
                    for s in t.chars().map(from_char) {
                        out.push(KeyEvent::Key { down: true, sym: s });
                        out.push(KeyEvent::Key { down: false, sym: s });
                    }
                }
                Event::Copy | Event::Cut | Event::Paste(_) | Event::PasteImage(_) => {
                    self.pasted |= matches!(e, Event::Paste(_) | Event::PasteImage(_));
                    let s = match e {
                        Event::Copy => 'c',
                        Event::Cut => 'x',
                        _ => 'v',
                    } as u32;
                    if !self.mods.ctrl {
                        out.push(KeyEvent::Key { down: true, sym: sym::CTRL_L });
                        self.mods.ctrl = true;
                    }
                    out.push(KeyEvent::Key { down: true, sym: s });
                    out.push(KeyEvent::Key { down: false, sym: s });
                }
                _ => return true,
            }
            false
        });
        out
    }

    fn sync(&mut self, m: Modifiers, out: &mut Vec<KeyEvent>) {
        for (now, before, s) in [
            (m.shift, self.mods.shift, sym::SHIFT_L),
            (m.ctrl, self.mods.ctrl, sym::CTRL_L),
            (m.alt, self.mods.alt, sym::ALT_L),
        ] {
            if now != before {
                out.push(KeyEvent::Key { down: now, sym: s });
            }
        }
        self.mods = m;
    }

    fn key(&mut self, k: Key, pressed: bool, m: Modifiers, out: &mut Vec<KeyEvent>) {
        if !pressed {
            if let Some(i) = self.down.iter().position(|d| d.0 == k) {
                out.push(KeyEvent::Key { down: false, sym: self.down.swap_remove(i).1 });
            } else if k == Key::V && !std::mem::take(&mut self.pasted) && m.ctrl {
                // Sin texto en el portapapeles, egui se calla el Ctrl+V.
                out.push(KeyEvent::Key { down: true, sym: 'v' as u32 });
                out.push(KeyEvent::Key { down: false, sym: 'v' as u32 });
            }
            return;
        }
        if k == Key::F && m.ctrl && m.alt && m.shift {
            out.push(KeyEvent::ToggleFullscreen);
            return;
        }
        let named = named(k);
        // Las teclas con texto llegan como `Event::Text`, salvo con Ctrl o Alt.
        let s = named.or_else(|| {
            let name = k.symbol_or_name();
            let mut c = name.chars();
            let one = c.next().filter(|_| c.next().is_none())?;
            (m.ctrl || m.alt).then(|| from_char(one.to_ascii_lowercase()))
        });
        if let Some(s) = s {
            if !self.down.iter().any(|d| d.0 == k) {
                self.down.push((k, s));
            }
            out.push(KeyEvent::Key { down: true, sym: s });
        }
    }

    pub fn release_all(&mut self) -> Vec<KeyEvent> {
        let mut out = vec![];
        self.sync(Modifiers::NONE, &mut out);
        out.extend(self.down.drain(..).map(|(_, sym)| KeyEvent::Key { down: false, sym }));
        out
    }
}

fn named(k: Key) -> Option<u32> {
    Some(match k {
        Key::Enter => sym::RETURN,
        Key::Escape => sym::ESCAPE,
        Key::Tab => sym::TAB,
        Key::Backspace => sym::BACKSPACE,
        Key::Delete => sym::DELETE,
        Key::Insert => 0xff63,
        Key::Home => 0xff50,
        Key::ArrowLeft => 0xff51,
        Key::ArrowUp => 0xff52,
        Key::ArrowRight => 0xff53,
        Key::ArrowDown => 0xff54,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::End => 0xff57,
        _ => {
            let n: u32 = k.name().strip_prefix('F')?.parse().ok()?;
            sym::F1 + n - 1
        }
    })
}
