//! Store-only zip writer: a resource pack of a few JSON files needs no compression.

const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_OF_DIRECTORY: u32 = 0x0605_4b50;
/// Version 2.0, the baseline every reader accepts.
const VERSION: u16 = 20;
/// General purpose flag 11: names are UTF-8.
const UTF8_NAMES: u16 = 1 << 11;
/// MS-DOS date of 2026-01-01; a fixed stamp keeps the pack byte-identical between runs.
const DOS_DATE: u16 = (46 << 9) | (1 << 5) | 1;

/// Zip archive of (path, content) entries, stored uncompressed.
pub fn archive(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        put32(&mut out, LOCAL_HEADER);
        put_entry_fields(&mut out, name, data, crc);
        put16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        put32(&mut directory, CENTRAL_HEADER);
        put16(&mut directory, VERSION);
        put_entry_fields(&mut directory, name, data, crc);
        put16(&mut directory, 0);
        put16(&mut directory, 0);
        put16(&mut directory, 0);
        put16(&mut directory, 0);
        put32(&mut directory, 0);
        put32(&mut directory, offset);
        directory.extend_from_slice(name.as_bytes());
    }
    let directory_offset = out.len() as u32;
    out.extend_from_slice(&directory);
    put32(&mut out, END_OF_DIRECTORY);
    put16(&mut out, 0);
    put16(&mut out, 0);
    put16(&mut out, entries.len() as u16);
    put16(&mut out, entries.len() as u16);
    put32(&mut out, directory.len() as u32);
    put32(&mut out, directory_offset);
    put16(&mut out, 0);
    out
}

/// Fields shared by the local and the central header, from "version needed" through "file name length".
fn put_entry_fields(out: &mut Vec<u8>, name: &str, data: &[u8], crc: u32) {
    put16(out, VERSION);
    put16(out, UTF8_NAMES);
    put16(out, 0);
    put16(out, 0);
    put16(out, DOS_DATE);
    put32(out, crc);
    put32(out, data.len() as u32);
    put32(out, data.len() as u32);
    put16(out, name.len() as u16);
}

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
