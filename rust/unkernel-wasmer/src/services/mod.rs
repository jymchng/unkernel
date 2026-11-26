//! Host services used by the kernel imports: clocks, console and files.

pub mod clocks;
pub mod console;
pub mod fs;

pub use clocks::Clock;
pub use console::Console;
pub use fs::{Fd, FdTable};
