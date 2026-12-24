//! Lectura con búfer de los tipos básicos de RFB.
use super::{Result, proto};
use std::io::{BufReader, Read};

pub struct Wire<R: Read> {
    inner: BufReader<R>,
}

impl<R: Read> Wire<R> {
    pub fn new(r: R) -> Self {
        Self { inner: BufReader::with_capacity(256 * 1024, r) }
    }
    pub fn exact(&mut self, buf: &mut [u8]) -> Result<()> {
        Ok(self.inner.read_exact(buf)?)
    }
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut b = [0; N];
        self.exact(&mut b)?;
        Ok(b)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }
    pub fn vec(&mut self, len: usize, max: usize) -> Result<Vec<u8>> {
        if len > max {
            return proto(format!("bloque de {len} bytes, máximo {max}"));
        }
        let mut v = vec![0; len];
        self.exact(&mut v)?;
        Ok(v)
    }
    pub fn skip(&mut self, len: u64) -> Result<()> {
        let n = std::io::copy(&mut (&mut self.inner).take(len), &mut std::io::sink())?;
        if n < len {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        Ok(())
    }
    /// Texto precedido por su longitud de 32 bits.
    pub fn text(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8_lossy(&self.vec(n, 64 * 1024)?).trim().to_owned())
    }
}
