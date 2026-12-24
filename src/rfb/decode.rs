//! Decodificadores de rectángulos. Se pide siempre un formato de píxel de
//! 32 bits con los bytes en orden R, G, B, x, así que basta con fijar el alfa.
use super::framebuffer::{Cursor, Framebuffer};
use super::wire::Wire;
use super::{Rect, Result, VncError, enc, proto};
use flate2::{Decompress, FlushDecompress, Status};
use std::io::Read;
use std::sync::Mutex;

pub struct Decoder {
    tight: [Decompress; 4],
    zrle: Decompress,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            tight: std::array::from_fn(|_| Decompress::new(true)),
            zrle: Decompress::new(true),
        }
    }
}

/// Descomprime `input` completo en un flujo zlib persistente. Falla si
/// produce más de `max` bytes.
fn inflate(z: &mut Decompress, input: &[u8], max: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(max.min(input.len().saturating_mul(4) + 64) + 1);
    let mut pos = 0;
    loop {
        if out.len() > max {
            return proto("datos comprimidos más largos de lo esperado");
        }
        if out.len() == out.capacity() {
            out.reserve(out.len().max(4096));
        }
        let (i0, o0) = (z.total_in(), out.len());
        let st = z
            .decompress_vec(&input[pos..], &mut out, FlushDecompress::Sync)
            .map_err(|e| VncError::Protocol(format!("zlib: {e}")))?;
        let used = (z.total_in() - i0) as usize;
        pos += used;
        let stalled = used == 0 && out.len() == o0;
        let full = out.len() == out.capacity();
        if st == Status::StreamEnd || (pos == input.len() && !full) || (stalled && !full) {
            if out.len() > max {
                return proto("datos comprimidos más largos de lo esperado");
            }
            return Ok(out);
        }
    }
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.0.len() {
            return proto("datos incompletos");
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn rgb(&mut self) -> Result<[u8; 4]> {
        let p = self.take(3)?;
        Ok([p[0], p[1], p[2], 255])
    }
    fn run(&mut self) -> Result<usize> {
        let mut n = 1;
        loop {
            let b = self.u8()?;
            n += b as usize;
            if b != 255 {
                return Ok(n);
            }
        }
    }
}

fn tiles(r: Rect, size: usize) -> impl Iterator<Item = Rect> {
    (0..r.h).step_by(size).flat_map(move |y| {
        (0..r.w).step_by(size).map(move |x| Rect {
            x: r.x + x,
            y: r.y + y,
            w: size.min(r.w - x),
            h: size.min(r.h - y),
        })
    })
}

impl Decoder {
    pub fn rect<R: Read>(
        &mut self,
        w: &mut Wire<R>,
        fb: &Mutex<Framebuffer>,
        r: Rect,
        encoding: i32,
    ) -> Result<()> {
        fb.lock().unwrap().check(r)?;
        match encoding {
            enc::RAW => raw(w, fb, r),
            enc::COPY_RECT => {
                let (x, y) = (w.u16()? as usize, w.u16()? as usize);
                fb.lock().unwrap().copy(x, y, r)
            }
            enc::HEXTILE => hextile(w, fb, r),
            enc::TIGHT => self.tight(w, fb, r),
            enc::ZRLE => self.zrle(w, fb, r),
            other => proto(format!("codificación {other} no solicitada")),
        }
    }

    fn tight<R: Read>(&mut self, w: &mut Wire<R>, fb: &Mutex<Framebuffer>, r: Rect) -> Result<()> {
        let ctl = w.u8()?;
        for (i, z) in self.tight.iter_mut().enumerate() {
            if ctl & (1 << i) != 0 {
                z.reset(true);
            }
        }
        match ctl >> 4 {
            8 => {
                let [a, b, c] = w.array()?;
                fb.lock().unwrap().fill(r, [a, b, c, 255])
            }
            9 => {
                let n = compact_len(w)?;
                let jpg = w.vec(n, 1 << 24)?;
                let opts = zune_jpeg::zune_core::options::DecoderOptions::default()
                    .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
                let cur = zune_jpeg::zune_core::bytestream::ZCursor::new(jpg.as_slice());
                let mut d = zune_jpeg::JpegDecoder::new_with_options(cur, opts);
                let px = d.decode().map_err(|e| VncError::Protocol(format!("JPEG: {e:?}")))?;
                if d.dimensions() != Some((r.w, r.h)) {
                    return proto("JPEG de tamaño distinto al anunciado");
                }
                fb.lock().unwrap().blit(r, &px)
            }
            c if c < 8 => {
                let filter = if c & 4 != 0 { w.u8()? } else { 0 };
                let stream = (c & 3) as usize;
                match filter {
                    0 => {
                        let d = self.tight_data(w, stream, r.w * r.h * 3)?;
                        let px: Vec<u8> =
                            d.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
                        fb.lock().unwrap().blit(r, &px)
                    }
                    1 => {
                        let n = w.u8()? as usize + 1;
                        let pal = w.vec(n * 3, 768)?;
                        let stride = if n <= 2 { r.w.div_ceil(8) } else { r.w };
                        let d = self.tight_data(w, stream, stride * r.h)?;
                        let mut px = Vec::with_capacity(r.w * r.h * 4);
                        for row in d.chunks_exact(stride.max(1)) {
                            for x in 0..r.w {
                                let i = if n <= 2 {
                                    (row[x / 8] >> (7 - x % 8) & 1) as usize
                                } else {
                                    row[x] as usize
                                };
                                let Some(c) = pal.get(i * 3..i * 3 + 3) else {
                                    return proto("índice fuera de la paleta");
                                };
                                px.extend_from_slice(&[c[0], c[1], c[2], 255]);
                            }
                        }
                        fb.lock().unwrap().blit(r, &px)
                    }
                    2 => {
                        let d = self.tight_data(w, stream, r.w * r.h * 3)?;
                        fb.lock().unwrap().blit(r, &gradient(&d, r.w, r.h))
                    }
                    f => proto(format!("filtro Tight {f} desconocido")),
                }
            }
            c => proto(format!("compresión Tight {c} desconocida")),
        }
    }

    fn tight_data<R: Read>(&mut self, w: &mut Wire<R>, s: usize, size: usize) -> Result<Vec<u8>> {
        // Los bloques de menos de 12 bytes viajan sin comprimir.
        if size < 12 {
            return w.vec(size, 12);
        }
        let n = compact_len(w)?;
        let z = w.vec(n, 1 << 24)?;
        let d = inflate(&mut self.tight[s], &z, size)?;
        if d.len() != size {
            return proto("bloque Tight incompleto");
        }
        Ok(d)
    }

    fn zrle<R: Read>(&mut self, w: &mut Wire<R>, fb: &Mutex<Framebuffer>, r: Rect) -> Result<()> {
        let n = w.u32()? as usize;
        let z = w.vec(n, 1 << 28)?;
        let max = r.w * r.h * 5 + (r.w / 64 + 1) * (r.h / 64 + 1) * 512;
        let data = inflate(&mut self.zrle, &z, max)?;
        let mut b = Bytes(&data);
        let mut px = Vec::with_capacity(64 * 64 * 4);
        for t in tiles(r, 64) {
            let sub = b.u8()?;
            let total = t.w * t.h;
            px.clear();
            match sub {
                0 => {
                    for p in b.take(total * 3)?.chunks_exact(3) {
                        px.extend_from_slice(&[p[0], p[1], p[2], 255]);
                    }
                }
                1 => {
                    let c = b.rgb()?;
                    fb.lock().unwrap().fill(t, c)?;
                    continue;
                }
                2..=16 => {
                    let pal = (0..sub).map(|_| b.rgb()).collect::<Result<Vec<_>>>()?;
                    let bits = match sub {
                        2 => 1,
                        3..=4 => 2,
                        _ => 4,
                    };
                    for _ in 0..t.h {
                        let row = b.take((t.w * bits).div_ceil(8))?;
                        for x in 0..t.w {
                            let bit = x * bits;
                            let i = row[bit / 8] >> (8 - bits - bit % 8) & ((1 << bits) - 1);
                            match pal.get(i as usize) {
                                Some(c) => px.extend_from_slice(c),
                                None => return proto("índice fuera de la paleta"),
                            }
                        }
                    }
                }
                128 => {
                    while px.len() < total * 4 {
                        let c = b.rgb()?;
                        let n = b.run()?;
                        push_run(&mut px, c, n, total)?;
                    }
                }
                130..=255 => {
                    let pal = (0..sub - 128).map(|_| b.rgb()).collect::<Result<Vec<_>>>()?;
                    while px.len() < total * 4 {
                        let i = b.u8()?;
                        let n = if i & 128 != 0 { b.run()? } else { 1 };
                        let Some(&c) = pal.get((i & 127) as usize) else {
                            return proto("índice fuera de la paleta");
                        };
                        push_run(&mut px, c, n, total)?;
                    }
                }
                s => return proto(format!("subcodificación ZRLE {s} desconocida")),
            }
            fb.lock().unwrap().blit(t, &px)?;
        }
        Ok(())
    }
}

fn push_run(px: &mut Vec<u8>, c: [u8; 4], n: usize, total: usize) -> Result<()> {
    if px.len() / 4 + n > total {
        return proto("tramo RLE demasiado largo");
    }
    (0..n).for_each(|_| px.extend_from_slice(&c));
    Ok(())
}

fn compact_len<R: Read>(w: &mut Wire<R>) -> Result<usize> {
    let mut n = 0;
    for i in 0..3 {
        let b = w.u8()? as usize;
        if i == 2 {
            return Ok(n | b << 14);
        }
        n |= (b & 127) << (7 * i);
        if b & 128 == 0 {
            break;
        }
    }
    Ok(n)
}

fn gradient(d: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut px = vec![255u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                let at = |dx: usize, dy: usize| {
                    if x < dx || y < dy { 0 } else { px[((y - dy) * w + x - dx) * 4 + c] as i32 }
                };
                let guess = (at(1, 0) + at(0, 1) - at(1, 1)).clamp(0, 255) as u8;
                px[(y * w + x) * 4 + c] = guess.wrapping_add(d[(y * w + x) * 3 + c]);
            }
        }
    }
    px
}

fn raw<R: Read>(w: &mut Wire<R>, fb: &Mutex<Framebuffer>, r: Rect) -> Result<()> {
    if r.w == 0 {
        return Ok(());
    }
    let step = (1 << 18) / r.w + 1;
    for y in (0..r.h).step_by(step) {
        let part = Rect { y: r.y + y, h: step.min(r.h - y), ..r };
        let px = pixels(w, part.w * part.h)?;
        fb.lock().unwrap().blit(part, &px)?;
    }
    Ok(())
}

fn pixels<R: Read>(w: &mut Wire<R>, n: usize) -> Result<Vec<u8>> {
    let mut px = w.vec(n * 4, usize::MAX)?;
    px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    Ok(px)
}

fn hextile<R: Read>(w: &mut Wire<R>, fb: &Mutex<Framebuffer>, r: Rect) -> Result<()> {
    let (mut bg, mut fg) = ([0, 0, 0, 255], [0, 0, 0, 255]);
    let pixel = |w: &mut Wire<R>| -> Result<[u8; 4]> {
        let p: [u8; 4] = w.array()?;
        Ok([p[0], p[1], p[2], 255])
    };
    for t in tiles(r, 16) {
        let sub = w.u8()?;
        if sub & 1 != 0 {
            let px = pixels(w, t.w * t.h)?;
            fb.lock().unwrap().blit(t, &px)?;
            continue;
        }
        if sub & 2 != 0 {
            bg = pixel(w)?;
        }
        if sub & 4 != 0 {
            fg = pixel(w)?;
        }
        let mut px = bg.repeat(t.w * t.h);
        if sub & 8 != 0 {
            for _ in 0..w.u8()? {
                let c = if sub & 16 != 0 { pixel(w)? } else { fg };
                let [xy, wh] = w.array()?;
                let (x, y) = ((xy >> 4) as usize, (xy & 15) as usize);
                let (sw, sh) = ((wh >> 4) as usize + 1, (wh & 15) as usize + 1);
                if x + sw > t.w || y + sh > t.h {
                    return proto("subrectángulo Hextile fuera del mosaico");
                }
                for yy in y..y + sh {
                    let o = (yy * t.w + x) * 4;
                    px[o..o + sw * 4].chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&c));
                }
            }
        }
        fb.lock().unwrap().blit(t, &px)?;
    }
    Ok(())
}

/// Forma del cursor remoto; `r.x`, `r.y` son el punto activo.
pub fn cursor<R: Read>(w: &mut Wire<R>, r: Rect) -> Result<Cursor> {
    if r.w > 1024 || r.h > 1024 {
        return proto("cursor demasiado grande");
    }
    let mut rgba = pixels(w, r.w * r.h)?;
    let stride = r.w.div_ceil(8);
    let mask = w.vec(stride * r.h, usize::MAX)?;
    for y in 0..r.h {
        for x in 0..r.w {
            if mask[y * stride + x / 8] >> (7 - x % 8) & 1 == 0 {
                rgba[(y * r.w + x) * 4..][..4].fill(0);
            }
        }
    }
    Ok(Cursor { w: r.w, h: r.h, hot_x: r.x, hot_y: r.y, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    fn fb(w: usize, h: usize) -> Mutex<Framebuffer> {
        let mut f = Framebuffer::default();
        f.resize(w, h).unwrap();
        Mutex::new(f)
    }
    fn zip(z: &mut Compress, d: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(d.len() + 1024);
        z.compress_vec(d, &mut out, FlushCompress::Sync).unwrap();
        out
    }
    fn run(dec: &mut Decoder, f: &Mutex<Framebuffer>, r: Rect, e: i32, d: &[u8]) -> Result<()> {
        dec.rect(&mut Wire::new(d), f, r, e)
    }
    fn px(f: &Mutex<Framebuffer>, x: usize, y: usize) -> [u8; 3] {
        let f = f.lock().unwrap();
        let o = (y * f.w + x) * 4;
        assert_eq!(f.data[o + 3], 255);
        f.data[o..o + 3].try_into().unwrap()
    }
    fn full(w: usize, h: usize) -> Rect {
        Rect { x: 0, y: 0, w, h }
    }

    #[test]
    fn inflate_keeps_stream_state_between_blocks() {
        let (mut c, mut d) = (Compress::new(Compression::best(), true), Decompress::new(true));
        for len in [1usize, 64, 65, 4096, 300_000] {
            let src: Vec<u8> = (0..len).map(|i| (i / 7) as u8).collect();
            assert_eq!(inflate(&mut d, &zip(&mut c, &src), len).unwrap(), src);
        }
        assert!(inflate(&mut d, &zip(&mut c, &[1; 5000]), 100).is_err());
    }

    #[test]
    fn tight_fill_palette_copy_and_gradient() {
        let f = fb(8, 4);
        let mut dec = Decoder::default();
        run(&mut dec, &f, full(8, 4), enc::TIGHT, &[0x80, 1, 2, 3]).unwrap();
        assert_eq!(px(&f, 7, 3), [1, 2, 3]);
        // Paleta de 2 colores, 4 bytes: sin comprimir.
        let d = [0x40, 1, 1, 9, 9, 9, 7, 7, 7, 0x80, 0x01, 0, 0];
        run(&mut dec, &f, full(8, 4), enc::TIGHT, &d).unwrap();
        assert_eq!((px(&f, 0, 0), px(&f, 1, 0), px(&f, 7, 1)), ([7; 3], [9; 3], [7; 3]));
        // Copia comprimida por el flujo 1.
        let mut z = Compress::new(Compression::default(), true);
        let src: Vec<u8> = (0..96).collect();
        let body = zip(&mut z, &src);
        let mut d = vec![0x10, body.len() as u8];
        d.extend(&body);
        run(&mut dec, &f, full(8, 4), enc::TIGHT, &d).unwrap();
        assert_eq!(px(&f, 1, 1), [27, 28, 29]);
        // Gradiente: diferencias de 1 en la primera columna y 0 en el resto.
        let mut g = vec![0u8; 96];
        g[..3].fill(5);
        let body = zip(&mut z, &g);
        let mut d = vec![0x50, 2, body.len() as u8];
        d.extend(&body);
        run(&mut dec, &f, full(8, 4), enc::TIGHT, &d).unwrap();
        assert_eq!(px(&f, 7, 3), [5; 3]);
    }

    #[test]
    fn zrle_every_subencoding() {
        let f = fb(4, 2);
        let mut dec = Decoder::default();
        let mut z = Compress::new(Compression::default(), true);
        let mut go = |tile: &[u8]| {
            let b = zip(&mut z, tile);
            let mut d = (b.len() as u32).to_be_bytes().to_vec();
            d.extend(b);
            run(&mut dec, &f, full(4, 2), enc::ZRLE, &d)
        };
        go(&[1, 1, 2, 3]).unwrap();
        assert_eq!(px(&f, 3, 1), [1, 2, 3]);
        go(&[2, 0, 0, 0, 8, 8, 8, 0b0101_0000, 0b1000_0000]).unwrap();
        assert_eq!((px(&f, 1, 0), px(&f, 2, 0), px(&f, 0, 1)), ([8; 3], [0; 3], [8; 3]));
        go(&[3, 0, 0, 0, 1, 1, 1, 2, 2, 2, 0b00_01_10_00, 0b10_00_00_01]).unwrap();
        assert_eq!((px(&f, 2, 0), px(&f, 3, 1)), ([2; 3], [1; 3]));
        go(&[128, 5, 5, 5, 4, 6, 6, 6, 2]).unwrap();
        assert_eq!((px(&f, 0, 1), px(&f, 1, 1)), ([5; 3], [6; 3]));
        go(&[130, 3, 3, 3, 4, 4, 4, 0, 129, 6]).unwrap();
        assert_eq!((px(&f, 0, 0), px(&f, 3, 1)), ([3; 3], [4; 3]));
        assert!(go(&[128, 5, 5, 5, 200]).is_err());
    }

    #[test]
    fn hextile_background_and_subrects() {
        let f = fb(18, 16);
        let mut d = vec![2 | 4 | 8, 1, 1, 1, 0, 2, 2, 2, 0, 1, 0x11, 0x00];
        d.push(0); // segundo mosaico: hereda el fondo
        run(&mut Decoder::default(), &f, full(18, 16), enc::HEXTILE, &d).unwrap();
        assert_eq!((px(&f, 1, 1), px(&f, 2, 1), px(&f, 17, 15)), ([2; 3], [1; 3], [1; 3]));
    }

    #[test]
    fn random_garbage_never_panics() {
        let mut dec = Decoder::default();
        let mut s = 1u64;
        for _ in 0..20_000 {
            let d: Vec<u8> = (0..60)
                .map(|_| {
                    s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (s >> 40) as u8
                })
                .collect();
            let f = fb(20, 20);
            for e in [enc::RAW, enc::COPY_RECT, enc::HEXTILE, enc::TIGHT, enc::ZRLE] {
                let _ = run(&mut dec, &f, full(20, 20), e, &d);
            }
        }
    }
}
