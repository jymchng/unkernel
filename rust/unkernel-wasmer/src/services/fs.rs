//! The guest's file-descriptor table.
//!
//! The kernel only asks for a read-only initrd: WASI fds 0/1/2 are the console
//! and fd 3 is a preopened `/` whose only entry is the initramfs image
//! (`js/core/wasi.ts:198-203`).  Anything else is `EBADF`/`ENOENT`, never a
//! silent success.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

/// One open descriptor.
#[derive(Debug)]
pub enum Fd {
    /// Console input (fd 0).
    Stdin,
    /// Console output (fd 1).
    Stdout,
    /// Console error output (fd 2).
    Stderr,
    /// A preopened read-only directory.
    Dir {
        /// The preopen's name as the guest sees it.
        name: Vec<u8>,
        /// Its files.
        files: BTreeMap<String, Arc<Vec<u8>>>,
    },
    /// An open read-only file.
    File {
        /// The file's bytes.
        data: Arc<Vec<u8>>,
        /// Read offset.
        pos: usize,
    },
}

/// WASI file types (`js/core/wasi.ts:41-44`).
pub const FILETYPE_CHARACTER_DEVICE: u8 = 2;
/// A directory.
pub const FILETYPE_DIRECTORY: u8 = 3;
/// A regular file.
pub const FILETYPE_REGULAR_FILE: u8 = 4;

/// The descriptor table.
#[derive(Debug)]
pub struct FdTable {
    fds: BTreeMap<u32, Fd>,
}

impl FdTable {
    /// A table with the console and a preopened `/` holding `files`.
    pub fn new(files: BTreeMap<String, Arc<Vec<u8>>>) -> Self {
        let mut fds = BTreeMap::new();
        fds.insert(0, Fd::Stdin);
        fds.insert(1, Fd::Stdout);
        fds.insert(2, Fd::Stderr);
        fds.insert(
            3,
            Fd::Dir {
                name: b"/".to_vec(),
                files,
            },
        );
        Self { fds }
    }

    /// Look up a descriptor.
    pub fn get(&self, fd: u32) -> Option<&Fd> {
        self.fds.get(&fd)
    }

    /// Look up a descriptor mutably.
    pub fn get_mut(&mut self, fd: u32) -> Option<&mut Fd> {
        self.fds.get_mut(&fd)
    }

    /// Open a file and return its new descriptor (always >= 4, like the
    /// JavaScript runtime).
    pub fn open_file(&mut self, data: Arc<Vec<u8>>) -> u32 {
        let mut fd = 4;
        while self.fds.contains_key(&fd) {
            fd += 1;
        }
        self.fds.insert(fd, Fd::File { data, pos: 0 });
        fd
    }

    /// Close a descriptor.  Only open files may be closed; the console and
    /// preopens are permanent (`js/core/wasi.ts:438-443`).
    pub fn close(&mut self, fd: u32) -> bool {
        match self.fds.get(&fd) {
            Some(Fd::File { .. }) => {
                self.fds.remove(&fd);
                true
            }
            _ => false,
        }
    }

    /// Drain queued input from a stdin descriptor.
    pub fn drain_input(queue: &mut VecDeque<u8>, max: usize) -> Vec<u8> {
        let n = max.min(queue.len());
        queue.drain(..n).collect()
    }
}
