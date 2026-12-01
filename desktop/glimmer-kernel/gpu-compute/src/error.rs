//! Error type shared by every layer.

use crate::rm::status::{self, NvStatus};
use core::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The OS/transport refused the escape (Linux: negative errno from ioctl/open/mmap).
    Os { op: &'static str, errno: i32 },
    /// The RM ran the call and returned a failure status.
    Rm { op: &'static str, status: NvStatus },
    /// The running RM is not the release this crate's ABI was taken from.
    VersionMismatch { expected: &'static str, found: alloc::string::String },
    /// No NVIDIA GPU (or not the requested one) is visible.
    NoDevice,
    /// A class this layer needs is not in the GPU's class list.
    MissingClass(&'static str),
    /// Bad cubin / ELF input.
    Cubin(&'static str),
    /// A kernel launch was given arguments that do not fit the kernel.
    Launch(&'static str),
    /// Waiting for a GPU fence took too long.
    Timeout { what: &'static str, value: u64, seen: u64 },
    /// Out of a fixed resource (GPFIFO slots, pushbuffer space, ...).
    Exhausted(&'static str),
}

pub type Result<T> = core::result::Result<T, Error>;

impl Error {
    pub(crate) fn rm(op: &'static str, status: NvStatus) -> Self {
        Error::Rm { op, status }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Os { op, errno } => write!(f, "{op}: OS error {errno}"),
            Error::Rm { op, status } => match status::describe(*status) {
                Some((name, desc)) => write!(f, "{op}: RM status {status:#x} {name} ({desc})"),
                None => write!(f, "{op}: RM status {status:#x}"),
            },
            Error::VersionMismatch { expected, found } => {
                write!(f, "RM version mismatch: this crate speaks {expected}, driver is {found}")
            }
            Error::NoDevice => write!(f, "no NVIDIA GPU found"),
            Error::MissingClass(c) => write!(f, "GPU does not expose class {c}"),
            Error::Cubin(m) => write!(f, "cubin: {m}"),
            Error::Launch(m) => write!(f, "launch: {m}"),
            Error::Timeout { what, value, seen } => {
                write!(f, "timeout waiting for {what} >= {value} (last seen {seen})")
            }
            Error::Exhausted(m) => write!(f, "out of {m}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Error {}
