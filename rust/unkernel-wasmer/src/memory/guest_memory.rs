//! Checked access to guest linear memory.
//!
//! Every access validates the range against the *current* size of the guest
//! memory and uses checked pointer arithmetic, so a hostile guest cannot make
//! the host read or write outside the sandbox.  The abstraction never holds a
//! borrow of the store: callers pass a store reference for each operation, so
//! no guest-memory view can accidentally be kept across an `.await` boundary
//! (see `docs/architecture/native-runtime.md`).

use wasmer::{AsStoreMut, AsStoreRef, Memory, MemoryView};

use crate::error::{Result, RuntimeError};

/// A handle to the guest's linear memory with bounds-checked accessors.
#[derive(Debug, Clone)]
pub struct GuestMemory {
    memory: Memory,
}

impl GuestMemory {
    /// Wrap a Wasmer memory handle.  The handle is cheap to clone and stays
    /// valid across memory growth; only views are invalidated by growth.
    pub fn new(memory: Memory) -> Self {
        Self { memory }
    }

    /// The underlying Wasmer memory (needed to pass it as an `env.memory`
    /// import during instantiation).
    pub fn as_memory(&self) -> &Memory {
        &self.memory
    }

    /// Current size in bytes.
    ///
    /// `MemoryView::size` returns wasm *pages* in Wasmer 7; converting through
    /// `Pages::bytes` keeps every bounds check in bytes.
    pub fn size(&self, store: &impl AsStoreRef) -> u64 {
        self.memory.view(store).size().bytes().0 as u64
    }

    fn view<'a>(&self, store: &'a (impl AsStoreRef + ?Sized)) -> MemoryView<'a> {
        self.memory.view(store)
    }

    /// Validate `addr..addr+len` against the current size without touching
    /// the data.
    pub fn check_range(&self, store: &impl AsStoreRef, addr: u64, len: u64) -> Result<()> {
        let size = self.size(store);
        let end = addr
            .checked_add(len)
            .ok_or_else(|| RuntimeError::GuestMemory(format!("pointer overflow at 0x{addr:x}+0x{len:x}")))?;
        if end > size {
            return Err(RuntimeError::GuestMemory(format!(
                "out-of-bounds access at 0x{addr:x}..0x{end:x} (memory is 0x{size:x} bytes)"
            )));
        }
        Ok(())
    }

    /// Copy `len` bytes out of guest memory.
    pub fn read(&self, store: &impl AsStoreRef, addr: u64, len: usize) -> Result<Vec<u8>> {
        self.check_range(store, addr, len as u64)?;
        let mut buf = vec![0u8; len];
        self.view(store)
            .read(addr, &mut buf)
            .map_err(|e| RuntimeError::GuestMemory(format!("read 0x{addr:x}..+{len:#x}: {e}")))?;
        Ok(buf)
    }

    /// Copy `data` into guest memory.
    pub fn write(&self, store: &mut impl AsStoreMut, addr: u64, data: &[u8]) -> Result<()> {
        self.check_range(store, addr, data.len() as u64)?;
        self.view(store)
            .write(addr, data)
            .map_err(|e| RuntimeError::GuestMemory(format!("write 0x{addr:x}..+{:#x}: {e}", data.len())))?;
        Ok(())
    }

    /// Read a little-endian `u16` (WASI structures are little-endian).
    pub fn read_u16(&self, store: &impl AsStoreRef, addr: u64) -> Result<u16> {
        let b = self.read(store, addr, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    /// Read a little-endian `u32`.
    pub fn read_u32(&self, store: &impl AsStoreRef, addr: u64) -> Result<u32> {
        let b = self.read(store, addr, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Read a little-endian `u64`.
    pub fn read_u64(&self, store: &impl AsStoreRef, addr: u64) -> Result<u64> {
        let b = self.read(store, addr, 8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Write a little-endian `u16`.
    pub fn write_u16(&self, store: &mut impl AsStoreMut, addr: u64, value: u16) -> Result<()> {
        self.write(store, addr, &value.to_le_bytes())
    }

    /// Write a little-endian `u32`.
    pub fn write_u32(&self, store: &mut impl AsStoreMut, addr: u64, value: u32) -> Result<()> {
        self.write(store, addr, &value.to_le_bytes())
    }

    /// Write a little-endian `u64`.
    pub fn write_u64(&self, store: &mut impl AsStoreMut, addr: u64, value: u64) -> Result<()> {
        self.write(store, addr, &value.to_le_bytes())
    }

    /// Write `count` zero bytes.
    pub fn write_zeroes(&self, store: &mut impl AsStoreMut, addr: u64, count: usize) -> Result<()> {
        self.write(store, addr, &vec![0u8; count])
    }

    /// Read a NUL-terminated string of at most `max` bytes starting at `addr`.
    pub fn read_cstr(&self, store: &impl AsStoreRef, addr: u64, max: usize) -> Result<String> {
        let size = self.size(store);
        if addr >= size {
            return Err(RuntimeError::GuestMemory(format!(
                "string at 0x{addr:x} starts beyond the end of memory (0x{size:x})"
            )));
        }
        let limit = std::cmp::min(max as u64, size - addr) as usize;
        let bytes = self.read(store, addr, limit)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(limit);
        Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
    }
}
