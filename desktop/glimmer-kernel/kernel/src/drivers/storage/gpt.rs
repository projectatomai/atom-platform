//! GUID Partition Table: primary header and entries, CRC32-checked, with
//! fallback to the backup header at the end of the disk. Read-only: this
//! kernel never writes a partition table.

use super::block::{read_bytes, BlockDevice, Error};
use super::crc32;
use crate::log;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    /// From the canonical text form's fields (mixed-endian on disk).
    pub const fn new(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
        let a = a.to_le_bytes();
        let b = b.to_le_bytes();
        let c = c.to_le_bytes();
        Guid([a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
    }
    pub fn is_zero(&self) -> bool {
        self.0 == [0; 16]
    }
}

impl core::fmt::Display for Guid {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let g = &self.0;
        write!(
            f,
            "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            u32::from_le_bytes([g[0], g[1], g[2], g[3]]),
            u16::from_le_bytes([g[4], g[5]]),
            u16::from_le_bytes([g[6], g[7]]),
            g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
        )
    }
}

pub const ESP: Guid = Guid::new(0xC12A7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]);
/// Glimmer's own data partition type. Partitions of this type are the only
/// ones (besides `\EFI\GLIMMER\` on the ESP) that Glimmer will write to.
pub const GLIMMER_DATA: Guid = Guid::new(0x470E63DF, 0x9A6F, 0x424B, [0xA7, 0x0B, 0xD8, 0xAB, 0x1A, 0xC7, 0xD2, 0x60]);
pub const LINUX_FS: Guid = Guid::new(0x0FC63DAF, 0x8483, 0x4772, [0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4]);
pub const LINUX_ROOT_X64: Guid = Guid::new(0x4F68BCE3, 0xE8CD, 0x4DB1, [0x96, 0xE7, 0xFB, 0xCA, 0xF9, 0x84, 0xB7, 0x09]);
pub const LINUX_HOME: Guid = Guid::new(0x933AC7E1, 0x2EB4, 0x4F13, [0xB8, 0x44, 0x0E, 0x14, 0xE2, 0xAE, 0xF9, 0x15]);
pub const MS_BASIC: Guid = Guid::new(0xEBD0A0A2, 0xB9E5, 0x4433, [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]);

pub fn type_name(t: &Guid) -> &'static str {
    const T: &[(Guid, &str)] = &[
        (ESP, "EFI System"),
        (GLIMMER_DATA, "Glimmer data"),
        (LINUX_FS, "Linux filesystem"),
        (LINUX_ROOT_X64, "Linux root (x86-64)"),
        (LINUX_HOME, "Linux home"),
        (MS_BASIC, "Microsoft basic data"),
        (Guid::new(0x0657FD6D, 0xA4AB, 0x4C6F, [0x84, 0x42, 0xF9, 0x64, 0xF2, 0xEF, 0x1E, 0x15]), "Linux swap"),
        (Guid::new(0xE6D6D379, 0xF507, 0x44C2, [0xA2, 0x3C, 0x23, 0x8F, 0x2A, 0x3D, 0xF9, 0x28]), "Linux LVM"),
        (Guid::new(0xCA7D7CCB, 0x63ED, 0x4C53, [0x86, 0x1C, 0x17, 0x42, 0x53, 0x60, 0x59, 0xCC]), "Linux LUKS"),
        (Guid::new(0xBC13C2FF, 0x59E6, 0x4262, [0xA3, 0x52, 0xB2, 0x75, 0xFD, 0x6F, 0x71, 0x72]), "Linux /boot (XBOOTLDR)"),
        (Guid::new(0xE3C9E316, 0x0B5C, 0x4DB8, [0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE]), "Microsoft reserved"),
        (Guid::new(0xDE94BBA4, 0x06D1, 0x4D40, [0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC]), "Windows recovery"),
        (Guid::new(0x21686148, 0x6449, 0x6E6F, [0x74, 0x4E, 0x65, 0x65, 0x64, 0x45, 0x46, 0x49]), "BIOS boot"),
    ];
    T.iter().find(|(g, _)| g == t).map(|(_, n)| *n).unwrap_or("unknown type")
}

pub struct Entry {
    pub index: u32,
    pub type_guid: Guid,
    pub unique: Guid,
    pub first: u64,
    pub last: u64,
    pub attrs: u64,
    pub name: String,
}

pub struct Table {
    pub disk_guid: Guid,
    /// True if the primary header or array was bad and the backup was used.
    pub from_backup: bool,
    pub entries: Vec<Entry>,
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Read and verify the header at `lba`; returns the table or why it is bad.
fn read_at(dev: &dyn BlockDevice, lba: u64) -> Result<Table, String> {
    let bs = dev.block_size();
    let mut h = vec![0u8; bs];
    dev.read_blocks(lba, &mut h).map_err(|e| format!("{}", e))?;
    if &h[0..8] != b"EFI PART" {
        return Err(String::from("no signature"));
    }
    let hsize = le32(&h, 12) as usize;
    if hsize < 92 || hsize > bs {
        return Err(format!("bad header size {}", hsize));
    }
    let want = le32(&h, 16);
    let mut hc = h[..hsize].to_vec();
    hc[16..20].fill(0);
    let got = crc32(&hc);
    if got != want {
        return Err(format!("header CRC32 {:08x}, expected {:08x}", got, want));
    }
    if le64(&h, 24) != lba {
        return Err(String::from("header MyLBA mismatch"));
    }
    let n = le32(&h, 80) as usize;
    let esz = le32(&h, 84) as usize;
    if esz < 128 || esz % 8 != 0 || n > 4096 {
        return Err(format!("bad entry geometry {} x {}", n, esz));
    }
    let mut arr = vec![0u8; n * esz];
    read_bytes(dev, le64(&h, 72) * bs as u64, &mut arr).map_err(|e| format!("{}", e))?;
    let acrc = crc32(&arr);
    if acrc != le32(&h, 88) {
        return Err(format!("entry array CRC32 {:08x}, expected {:08x}", acrc, le32(&h, 88)));
    }
    let mut entries = Vec::new();
    for i in 0..n {
        let e = &arr[i * esz..(i + 1) * esz];
        let t = Guid(e[0..16].try_into().unwrap());
        if t.is_zero() {
            continue;
        }
        let units: Vec<u16> = e[56..128].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
        let name = char::decode_utf16(units).map(|r| r.unwrap_or('?')).collect();
        let (first, last) = (le64(e, 32), le64(e, 40));
        if last < first || last >= dev.num_blocks() {
            log!("gpt: entry {} has a bad range {}..{}; ignored", i + 1, first, last);
            continue;
        }
        entries.push(Entry {
            index: i as u32 + 1,
            type_guid: t,
            unique: Guid(e[16..32].try_into().unwrap()),
            first,
            last,
            attrs: le64(e, 48),
            name,
        });
    }
    Ok(Table { disk_guid: Guid(h[56..72].try_into().unwrap()), from_backup: false, entries })
}

/// Parse the GPT on `dev`. `Ok(None)` means the disk has no GPT at all.
pub fn parse(dev: &dyn BlockDevice, name: &str) -> Result<Option<Table>, Error> {
    match read_at(dev, 1) {
        Ok(t) => return Ok(Some(t)),
        Err(why) => {
            let last = dev.num_blocks() - 1;
            match read_at(dev, last) {
                Ok(mut t) => {
                    log!("gpt: {}: primary header bad ({}); using the backup at LBA {}", name, why, last);
                    t.from_backup = true;
                    Ok(Some(t))
                }
                Err(why2) if why == "no signature" && why2 == "no signature" => Ok(None),
                Err(why2) => {
                    log!("gpt: {}: primary ({}) and backup ({}) both bad", name, why, why2);
                    Err(Error::Corrupt("GPT"))
                }
            }
        }
    }
}
