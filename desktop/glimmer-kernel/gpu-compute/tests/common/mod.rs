//! Shared test helpers.
#![allow(dead_code)]

pub mod fake;

use std::collections::HashMap;

/// `tests/data/rm-abi.txt`: sizes, offsets, constants and bit fields printed by
/// gcc from the real open-gpu-kernel-modules 620.70.06 headers (tools/abi-probe).
pub struct Golden {
    pub sizes: HashMap<String, u64>,
    pub offsets: HashMap<String, u64>,
    pub consts: HashMap<String, u64>,
    pub fields: HashMap<String, (u32, u32)>,
}

impl Golden {
    /// The 620.70.06 table (the crate's main ABI).
    pub fn load() -> Golden {
        Golden::parse(include_str!("../data/rm-abi.txt"))
    }

    /// The 595.91.07 table (Gojira's Ubuntu driver).
    pub fn load_595() -> Golden {
        Golden::parse(include_str!("../data/rm-abi-595.91.07.txt"))
    }

    /// The table for a driver release string.
    pub fn for_version(v: &str) -> Golden {
        if v.starts_with("595.") { Golden::load_595() } else { Golden::load() }
    }

    pub fn parse(text: &str) -> Golden {
        let mut g =
            Golden { sizes: HashMap::new(), offsets: HashMap::new(), consts: HashMap::new(), fields: HashMap::new() };
        for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let p: Vec<&str> = line.split_whitespace().collect();
            match p[0] {
                "size" => {
                    g.sizes.insert(p[1].into(), p[2].parse().unwrap());
                }
                "offset" => {
                    g.offsets.insert(p[1].into(), p[2].parse().unwrap());
                }
                "const" => {
                    g.consts.insert(p[1].into(), u64::from_str_radix(p[2].trim_start_matches("0x"), 16).unwrap());
                }
                "field" => {
                    g.fields.insert(p[1].into(), (p[2].parse().unwrap(), p[3].parse().unwrap()));
                }
                other => panic!("bad golden line kind {other}"),
            }
        }
        g
    }

    pub fn field(&self, name: &str) -> (u32, u32) {
        *self.fields.get(name).unwrap_or_else(|| panic!("no golden field {name}"))
    }

    pub fn qmd(&self, name: &str) -> (u32, u32) {
        self.field(&format!("NVC6C0_QMDV03_00_{name}"))
    }
}

/// Reads bits `hi:lo` (absolute) from a little-endian byte image, independently of the crate's code.
pub fn get_bits(bytes: &[u8], (hi, lo): (u32, u32)) -> u64 {
    let mut v = 0u64;
    for (i, bit) in (lo..=hi).enumerate() {
        let (byte, b) = ((bit / 8) as usize, bit % 8);
        if (bytes[byte] >> b) & 1 != 0 {
            v |= 1 << i;
        }
    }
    v
}

pub const VECADD: &[u8] = include_bytes!("../../kernels/vecadd.sm_89.cubin");
pub const SGEMM: &[u8] = include_bytes!("../../kernels/sgemm.sm_89.cubin");
