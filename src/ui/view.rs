//! Qué trozo de la pantalla remota se ve y a qué tamaño. Solo cálculo.
use crate::rfb::Rect;
use crate::rfb::framebuffer::Framebuffer;
use crate::store::{Screen, Zoom};

/// De dónde salen los números 1, 2, 3… del selector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    /// El servidor dice dónde está cada monitor.
    Server,
    /// UltraVNC: se le pide que envíe solo ese monitor.
    Switch,
    /// El servidor solo manda el escritorio entero; se divide aquí.
    Split,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Screens {
    pub source: Source,
    pub count: usize,
    areas: Vec<Rect>,
}

impl Screens {
    pub fn new(fb: &Framebuffer, monitors: u8, split: Option<(u8, u8)>) -> Self {
        let (w, h) = (fb.w, fb.h);
        if let Some((cols, rows)) = split {
            return Self::grid(w, h, cols.into(), rows.into());
        }
        if fb.screens.len() > 1 {
            let mut areas = fb.screens.clone();
            areas.sort_by_key(|r| (r.x, r.y));
            return Self { source: Source::Server, count: areas.len(), areas };
        }
        if monitors > 1 {
            return Self { source: Source::Switch, count: monitors.into(), areas: vec![] };
        }
        // Más ancho que cualquier monitor corriente: serán varios en fila.
        let ratio = w as f32 / h.max(1) as f32;
        let cols = if ratio > 3.0 { (ratio / 1.78).round() as usize } else { 1 };
        Self::grid(w, h, cols, 1)
    }

    fn grid(w: usize, h: usize, cols: usize, rows: usize) -> Self {
        let (cols, rows) = (cols.clamp(1, 8), rows.clamp(1, 8));
        let cut = |n: usize, i: usize, total: usize| total * i / n;
        let areas: Vec<Rect> = (0..rows * cols)
            .map(|i| {
                let (c, r) = (i % cols, i / cols);
                let (x, y) = (cut(cols, c, w), cut(rows, r, h));
                Rect { x, y, w: cut(cols, c + 1, w) - x, h: cut(rows, r + 1, h) - y }
            })
            .collect();
        Self { source: Source::Split, count: areas.len(), areas }
    }

    /// La zona visible, siempre dentro de la imagen y nunca vacía.
    pub fn area(&self, screen: Screen, w: usize, h: usize) -> Rect {
        let all = Rect { x: 0, y: 0, w, h };
        let r = match screen {
            Screen::All => return all,
            Screen::One(i) => match self.areas.get(i as usize) {
                Some(r) => *r,
                None => return all,
            },
            Screen::Zone(x, y, w, h) => {
                Rect { x: x.into(), y: y.into(), w: w.into(), h: h.into() }
            }
        };
        // La resolución remota pudo cambiar desde que se eligió.
        if r.x >= w || r.y >= h || r.w == 0 || r.h == 0 {
            return all;
        }
        Rect { w: r.w.min(w - r.x), h: r.h.min(h - r.y), ..r }
    }
}

pub const STEPS: [u16; 15] = [10, 25, 33, 50, 67, 75, 90, 100, 110, 125, 150, 175, 200, 300, 400];

/// Píxeles de esta pantalla por cada píxel remoto.
pub fn scale(zoom: Zoom, area: (f32, f32), room: (f32, f32)) -> f32 {
    let k = match zoom {
        Zoom::Fit => (room.0 / area.0).min(room.1 / area.1),
        Zoom::Width => room.0 / area.0,
        Zoom::Percent(p) => return f32::from(p.clamp(5, 800)) / 100.0,
    };
    // A tamaño casi real, el píxel exacto se ve mejor que el escalado.
    if (k - 1.0).abs() < 0.01 { 1.0 } else { k.max(0.01) }
}

/// El siguiente paso de zoom desde lo que se ve ahora.
pub fn step(scale: f32, up: bool) -> Zoom {
    let now = scale * 100.0;
    let p = if up {
        STEPS.into_iter().find(|&s| f32::from(s) > now + 0.5)
    } else {
        STEPS.into_iter().rev().find(|&s| f32::from(s) < now - 0.5)
    };
    Zoom::Percent(p.unwrap_or(if up { STEPS[STEPS.len() - 1] } else { STEPS[0] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fb(w: usize, h: usize) -> Framebuffer {
        let mut f = Framebuffer::default();
        f.resize(w, h).unwrap();
        f
    }
    const fn r(x: usize, y: usize, w: usize, h: usize) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn server_layout_goes_left_to_right() {
        let mut f = fb(3286, 1080);
        f.screens = vec![r(1366, 0, 1920, 1080), r(0, 100, 1366, 768)];
        let s = Screens::new(&f, 0, None);
        assert_eq!((s.source, s.count), (Source::Server, 2));
        assert_eq!(s.area(Screen::One(0), f.w, f.h), r(0, 100, 1366, 768));
        assert_eq!(s.area(Screen::One(1), f.w, f.h), r(1366, 0, 1920, 1080));
        assert_eq!(s.area(Screen::All, f.w, f.h), r(0, 0, 3286, 1080));
    }

    #[test]
    fn wide_desktops_are_split_and_normal_ones_are_not() {
        let n = |w, h| Screens::new(&fb(w, h), 0, None).count;
        assert_eq!([n(1920, 1080), n(3440, 1440), n(3840, 1080), n(5760, 1080)], [1, 1, 2, 3]);
        let f = fb(3841, 2161);
        let s = Screens::new(&f, 0, Some((2, 2)));
        assert_eq!(s.area(Screen::One(3), f.w, f.h), r(1920, 1080, 1921, 1081));
    }

    #[test]
    fn ultravnc_switches_on_the_server() {
        let f = fb(1920, 1080);
        let s = Screens::new(&f, 3, None);
        assert_eq!((s.source, s.count), (Source::Switch, 3));
        assert_eq!(s.area(Screen::One(2), f.w, f.h), r(0, 0, 1920, 1080));
    }

    #[test]
    fn stale_choices_never_leave_the_picture() {
        let f = fb(800, 600);
        let s = Screens::new(&f, 0, None);
        assert_eq!(s.area(Screen::Zone(1920, 0, 10, 10), 800, 600), r(0, 0, 800, 600));
        assert_eq!(s.area(Screen::Zone(700, 500, 500, 500), 800, 600), r(700, 500, 100, 100));
        assert_eq!(s.area(Screen::One(7), 800, 600), r(0, 0, 800, 600));
    }

    #[test]
    fn zoom() {
        assert_eq!(scale(Zoom::Fit, (1920.0, 1080.0), (960.0, 1000.0)), 0.5);
        assert_eq!(scale(Zoom::Fit, (1000.0, 500.0), (1005.0, 900.0)), 1.0);
        assert_eq!(scale(Zoom::Width, (1000.0, 5000.0), (500.0, 100.0)), 0.5);
        assert_eq!(step(0.62, true), Zoom::Percent(67));
        assert_eq!(step(0.62, false), Zoom::Percent(50));
        assert_eq!(step(1.0, true), Zoom::Percent(110));
        assert_eq!(step(1.0, false), Zoom::Percent(90));
        assert_eq!(step(9.0, true), Zoom::Percent(400));
        assert_eq!(step(0.01, false), Zoom::Percent(10));
    }
}
