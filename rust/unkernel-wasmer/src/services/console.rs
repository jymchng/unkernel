//! The guest console: output to the host, input from the host.
//!
//! Output is the kernel's serial console (`fd_write` on fds 1 and 2).  Input
//! is the guest's stdin (`fd_read` on fd 0), fed by a dedicated OS thread so
//! the runtime's executor thread never blocks.  Readiness is signalled with a
//! `Notify` so `poll_oneoff` can wait without polling.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

/// Where console output goes.
enum Sink {
    /// The host process's stdout.
    Stdout,
    /// An in-memory buffer (tests and benchmarks).
    Buffer(Arc<Mutex<Vec<u8>>>),
    /// Discard.
    Null,
}

/// Console output, input and their readiness notifications.
pub struct Console {
    out: Mutex<Sink>,
    input: Mutex<VecDeque<u8>>,
    input_ready: Arc<Notify>,
    input_eof: Arc<AtomicBool>,
    /// Last 4 KiB written to stderr: the kernel writes its panic message there
    /// before `proc_exit(253)` (`js/core/wasi.ts:403-410`).
    stderr_tail: Mutex<String>,
}

impl Console {
    /// A console attached to the host's stdio.
    pub fn stdio() -> Arc<Self> {
        Arc::new(Self {
            out: Mutex::new(Sink::Stdout),
            input: Mutex::new(VecDeque::new()),
            input_ready: Arc::new(Notify::new()),
            input_eof: Arc::new(AtomicBool::new(false)),
            stderr_tail: Mutex::new(String::new()),
        })
    }

    /// A console whose output is captured in memory and whose input is
    /// scripted by the test.  Returns the console and the output buffer.
    pub fn buffered() -> (Arc<Self>, Arc<Mutex<Vec<u8>>>) {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let console = Arc::new(Self {
            out: Mutex::new(Sink::Buffer(buffer.clone())),
            input: Mutex::new(VecDeque::new()),
            input_ready: Arc::new(Notify::new()),
            input_eof: Arc::new(AtomicBool::new(false)),
            stderr_tail: Mutex::new(String::new()),
        });
        (console, buffer)
    }

    /// Write guest output.
    pub fn write(&self, bytes: &[u8]) {
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *out {
            Sink::Stdout => {
                let stdout = std::io::stdout();
                let mut lock = stdout.lock();
                let _ = lock.write_all(bytes);
                let _ = lock.flush();
            }
            Sink::Buffer(buf) => buf
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(bytes),
            Sink::Null => {}
        }
    }

    /// Record guest stderr (also written to the sink) and keep the tail.
    pub fn write_err(&self, bytes: &[u8]) {
        self.write(bytes);
        let mut tail = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        tail.push_str(&String::from_utf8_lossy(bytes));
        if tail.len() > 4096 {
            let cut = tail.len() - 4096;
            let cut = tail
                .char_indices()
                .map(|(i, _)| i)
                .find(|i| *i >= cut)
                .unwrap_or(tail.len());
            *tail = tail[cut..].to_string();
        }
    }

    /// The last 4 KiB of guest stderr (the panic message).
    pub fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Queue bytes for the guest's stdin and wake any waiter.
    pub fn feed(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        {
            let mut q = self.input.lock().unwrap_or_else(|e| e.into_inner());
            q.extend(bytes);
        }
        self.input_ready.notify_waiters();
    }

    /// Signal that no more input will arrive (readers see EOF).
    pub fn close_input(&self) {
        self.input_eof.store(true, Ordering::SeqCst);
        self.input_ready.notify_waiters();
    }

    /// Bytes of input waiting to be read.
    pub fn pending_input(&self) -> usize {
        self.input.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Whether the input source reached end of file.
    pub fn input_closed(&self) -> bool {
        self.input_eof.load(Ordering::SeqCst)
    }

    /// Take up to `max` bytes of queued input.
    pub fn read_input(&self, max: usize) -> Vec<u8> {
        let mut q = self.input.lock().unwrap_or_else(|e| e.into_inner());
        let n = max.min(q.len());
        q.drain(..n).collect()
    }

    /// The notification fired when input arrives.
    pub fn input_ready(&self) -> Arc<Notify> {
        self.input_ready.clone()
    }

    /// Start the OS thread that copies the host's stdin into the queue.
    ///
    /// The thread blocks in `read(2)`, which cannot be interrupted portably;
    /// it is a daemon, and the process exits regardless.  This is the price of
    /// not blocking the executor thread, which is the requirement that matters.
    pub fn spawn_stdin_reader(self: &Arc<Self>) {
        let console = self.clone();
        std::thread::Builder::new()
            .name("unkernel-console-in".into())
            .spawn(move || {
                use std::io::Read;
                let stdin = std::io::stdin();
                let mut buf = [0u8; 4096];
                loop {
                    match stdin.lock().read(&mut buf) {
                        Ok(0) => {
                            console.close_input();
                            return;
                        }
                        Ok(n) => console.feed(&buf[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            console.close_input();
                            return;
                        }
                    }
                }
            })
            .ok();
    }
}
