//! Host-side harness for the kernel's TLS code: the same source files, run
//! against OpenSSL and published test vectors.
#![allow(dead_code)]

extern crate alloc;

pub mod random {
    pub fn fill(_: &mut [u8]) -> bool {
        false
    }
    pub fn next_u64() -> u64 {
        0
    }
}

/// SHA-256 goes the plain way here; the kernel compares both ways at boot.
pub mod arch {
    pub mod sha {
        pub fn available() -> bool {
            false
        }
        pub fn keeps_registers(_: &[u32; 64]) -> bool {
            true
        }
        pub fn compress(_: &mut [u32; 8], _: &[u8], _: &[u32; 64]) -> bool {
            false
        }
    }
}

pub mod serial {
    pub fn format(line: core::fmt::Arguments<'_>) {
        print!("{line}");
    }
}

#[path = "../../../kernel/src/auth.rs"]
pub mod auth;
#[path = "../../../kernel/src/ed25519.rs"]
pub mod ed25519;
#[path = "../../../kernel/src/tls/mod.rs"]
pub mod tls;
