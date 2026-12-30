//! Copia local de la pantalla remota, siempre en RGBA de 8 bits por canal.
use super::{Rect, Result, proto};

/// Límite de tamaño: suficiente para varios monitores 4K, evita que un
/// servidor defectuoso agote la memoria.
const MAX_PIXELS: usize = 100_000_000;
const MAX_DIRTY: usize = 48;

#[derive(Clone, Default)]
pub struct Cursor {
    pub w: usize,
    pub h: usize,
    pub hot_x: usize,
    pub hot_y: usize,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
pub struct Framebuffer {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
    /// Cambia cada vez que cambia el tamaño.
    pub generation: u64,
    /// Cambia cada vez que cambia algún píxel.
    pub changes: u64,
    dirty: Vec<Rect>,
    /// Monitores remotos, si el servidor los describe.
    pub screens: Vec<Rect>,
    pub cursor: Option<Cursor>,
    pub cursor_generation: u64,
}

impl Framebuffer {
    pub fn resize(&mut self, w: usize, h: usize) -> Result<()> {
        if w.saturating_mul(h) > MAX_PIXELS {
            return proto(format!("pantalla de {w}x{h} demasiado grande"));
        }
        if (w, h) != (self.w, self.h) || self.data.is_empty() {
            self.w = w;
            self.h = h;
            self.data.clear();
            self.data.resize(w * h * 4, 0);
            self.data.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            self.generation += 1;
            self.dirty.clear();
            self.screens.clear();
        }
        Ok(())
    }

    pub fn check(&self, r: Rect) -> Result<()> {
        if r.x + r.w > self.w || r.y + r.h > self.h {
            return proto(format!("rectángulo {r:?} fuera de {}x{}", self.w, self.h));
        }
        Ok(())
    }

    pub fn blit(&mut self, r: Rect, rgba: &[u8]) -> Result<()> {
        self.check(r)?;
        if r.w == 0 || r.h == 0 {
            return Ok(());
        }
        if rgba.len() < r.w * r.h * 4 {
            return proto("faltan píxeles");
        }
        for (row, src) in rgba.chunks_exact(r.w * 4).take(r.h).enumerate() {
            let o = ((r.y + row) * self.w + r.x) * 4;
            self.data[o..o + r.w * 4].copy_from_slice(src);
        }
        self.mark(r);
        Ok(())
    }

    pub fn fill(&mut self, r: Rect, px: [u8; 4]) -> Result<()> {
        self.check(r)?;
        for y in r.y..r.y + r.h {
            let o = (y * self.w + r.x) * 4;
            self.data[o..o + r.w * 4].chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&px));
        }
        self.mark(r);
        Ok(())
    }

    pub fn copy(&mut self, sx: usize, sy: usize, r: Rect) -> Result<()> {
        self.check(r)?;
        self.check(Rect { x: sx, y: sy, ..r })?;
        let mut line = |i: usize| {
            let s = ((sy + i) * self.w + sx) * 4;
            let d = ((r.y + i) * self.w + r.x) * 4;
            self.data.copy_within(s..s + r.w * 4, d);
        };
        // El orden importa cuando origen y destino se solapan.
        if sy < r.y {
            (0..r.h).rev().for_each(&mut line);
        } else {
            (0..r.h).for_each(&mut line);
        }
        self.mark(r);
        Ok(())
    }

    fn mark(&mut self, r: Rect) {
        if r.w == 0 || r.h == 0 {
            return;
        }
        self.changes += 1;
        if self.dirty.len() >= MAX_DIRTY {
            let all = self.dirty.drain(..).fold(r, union);
            self.dirty.push(all);
        } else {
            self.dirty.push(r);
        }
    }

    pub fn take_dirty(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.dirty)
    }

    pub fn region(&self, r: Rect) -> Vec<u8> {
        let mut out = Vec::with_capacity(r.w * r.h * 4);
        for y in r.y..r.y + r.h {
            let o = (y * self.w + r.x) * 4;
            out.extend_from_slice(&self.data[o..o + r.w * 4]);
        }
        out
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        w: (a.x + a.w).max(b.x + b.w) - x,
        h: (a.y + a.h).max(b.y + b.h) - y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(w: usize, h: usize) -> Framebuffer {
        let mut fb = Framebuffer::default();
        fb.resize(w, h).unwrap();
        let px: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 0, 0, 255]).collect();
        fb.blit(Rect { x: 0, y: 0, w, h }, &px).unwrap();
        fb
    }
    fn reds(fb: &Framebuffer) -> Vec<u8> {
        fb.data.chunks(4).map(|p| p[0]).collect()
    }

    #[test]
    fn copy_handles_overlap_in_every_direction() {
        let mut fb = numbered(3, 3);
        fb.copy(0, 0, Rect { x: 1, y: 1, w: 2, h: 2 }).unwrap();
        assert_eq!(reds(&fb), [0, 1, 2, 3, 0, 1, 6, 3, 4]);
        let mut fb = numbered(3, 3);
        fb.copy(1, 1, Rect { x: 0, y: 0, w: 2, h: 2 }).unwrap();
        assert_eq!(reds(&fb), [4, 5, 2, 7, 8, 5, 6, 7, 8]);
    }

    #[test]
    fn out_of_bounds_is_an_error_not_a_panic() {
        let mut fb = numbered(3, 3);
        let r = Rect { x: 2, y: 2, w: 2, h: 2 };
        assert!(fb.blit(r, &[0; 16]).is_err());
        assert!(fb.fill(r, [0; 4]).is_err());
        assert!(fb.copy(2, 2, Rect { x: 0, y: 0, w: 2, h: 2 }).is_err());
        assert!(fb.resize(65535, 65535).is_err());
    }

    #[test]
    fn dirty_list_collapses_without_losing_area() {
        let mut fb = numbered(100, 100);
        for i in 0..100 {
            fb.fill(Rect { x: i, y: i, w: 1, h: 1 }, [9; 4]).unwrap();
        }
        let d = fb.take_dirty();
        assert!(d.len() <= MAX_DIRTY);
        assert!((0..100).all(|i| d.iter().any(|r| r.x <= i && i < r.x + r.w && r.y <= i && i < r.y + r.h)));
    }
}
