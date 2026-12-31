//! kernel32 memory functions: Heap API and VirtualAlloc/VirtualFree/VirtualProtect/VirtualQuery,
//! and the Local/Global handle helpers both bitness kernel32 plugins export.

pub mod global;
pub mod heap;
pub mod local;
pub mod virtual_memory;

pub use global::*;
pub use heap::*;
pub use local::*;
pub use virtual_memory::*;
