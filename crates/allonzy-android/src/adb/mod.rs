// Unchained Droid: an on-device MCP server that lets an AI assistant control an Android phone.
// Copyright (C) 2026 Gallifree
// This program is free software: you can redistribute it and/or modify it under the terms of the
// GNU General Public License version 3. It comes WITHOUT ANY WARRANTY. See the LICENSE file.
// SPDX-License-Identifier: GPL-3.0-only

//! Copied from Unchained Droid (`phone_adb`).
//!
//! The smallest ADB client that lets the phone talk to its own adbd over Wireless debugging:
//! - [`pair`]: "Pair device with pairing code" (TLS 1.3, then SPAKE2 on the 6-digit code, then
//!   our public key sent encrypted) — AOSP `pairing_connection.cpp` / `pairing_auth.cpp`;
//! - [`exec`]: connect with the paired key (CNXN, STLS, TLS 1.3) and run one command through the
//!   `exec:` service — AOSP `adb.cpp` / `transport.cpp`.
//!
//! The RSA key and its ADB public-key string come from the caller (Android's Java crypto makes them).

pub mod spake2;
pub mod tls;

use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use spake2::{Role, Spake2};

const TIMEOUT: Duration = Duration::from_secs(10);

/// Pairs with the adbd listening at `addr` (the port shown under "Pair device with pairing code").
/// `public_key` is the ADB public-key line ("<base64> name"). Answers the phone's adb GUID.
pub fn pair(
    addr: SocketAddr,
    code: &str,
    key_pkcs8: &[u8],
    public_key: &str,
) -> Result<String, String> {
    let mut tls = tls::connect(open(addr)?, key_pkcs8)?;
    let mut exported = [0u8; 64];
    tls.conn
        .export_keying_material(&mut exported, b"adb-label\0", None)
        .map_err(|e| e.to_string())?;
    let password = [code.trim().as_bytes(), &exported].concat();

    let mut random = [0u8; 64];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| "no randomness")?;
    let spake = Spake2::new(
        Role::Alice,
        b"adb pair client\0",
        b"adb pair server\0",
        &password,
        random,
    );
    send_packet(&mut tls, SPAKE2_MSG, &spake.message())?;
    let theirs = read_packet(&mut tls, SPAKE2_MSG)?;
    let key = spake
        .finish(&theirs)
        .ok_or("the phone answered an invalid pairing message")?;

    let mut aes = [0u8; 16];
    Salt::new(HKDF_SHA256, &[])
        .extract(&key)
        .expand(&[b"adb pairing_auth aes-128-gcm key"], &AES_128_GCM)
        .and_then(|okm| okm.fill(&mut aes))
        .map_err(|_| "HKDF failed")?;
    let aes = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &aes).map_err(|_| "AES key")?);

    // PeerInfo: one type byte (0 = RSA public key) and the key line, zero-padded to 8192 bytes.
    let mut info = vec![0u8; PEER_INFO_SIZE];
    let line = public_key.as_bytes();
    if line.len() >= PEER_INFO_SIZE - 1 {
        return Err("public key too long".into());
    }
    info[1..1 + line.len()].copy_from_slice(line);
    aes.seal_in_place_append_tag(nonce(0), Aad::empty(), &mut info)
        .map_err(|_| "encryption failed")?;
    send_packet(&mut tls, PEER_INFO, &info)?;

    let mut answer = read_packet(&mut tls, PEER_INFO)?;
    // A wrong code gives a different key, so the phone's answer does not decrypt.
    let info = aes
        .open_in_place(nonce(0), Aad::empty(), &mut answer)
        .map_err(|_| "wrong pairing code")?;
    let guid = &info[1..];
    Ok(
        String::from_utf8_lossy(&guid[..guid.iter().position(|b| *b == 0).unwrap_or(guid.len())])
            .into_owned(),
    )
}

const SPAKE2_MSG: u8 = 0;
const PEER_INFO: u8 = 1;
const PEER_INFO_SIZE: usize = 8192;

/// AES-GCM nonce: a 64-bit little-endian message counter, zero-padded to 12 bytes.
fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&counter.to_le_bytes());
    Nonce::assume_unique_for_key(n)
}

/// Pairing packet: version 1, type, payload size (big-endian u32), payload.
fn send_packet(tls: &mut tls::Tls, kind: u8, payload: &[u8]) -> Result<(), String> {
    tls::write_all(
        tls,
        &[
            &[1, kind][..],
            &(payload.len() as u32).to_be_bytes(),
            payload,
        ]
        .concat(),
    )
}

fn read_packet(tls: &mut tls::Tls, kind: u8) -> Result<Vec<u8>, String> {
    let mut header = [0u8; 6];
    tls::read_exact(tls, &mut header).map_err(|_| "the phone closed the pairing connection (wrong code, or the pairing dialog was closed)")?;
    let size = u32::from_be_bytes(header[2..].try_into().unwrap()) as usize;
    if header[0] != 1 || header[1] != kind || size == 0 || size > 2 * PEER_INFO_SIZE {
        return Err(format!("unexpected pairing packet {header:?}"));
    }
    let mut payload = vec![0u8; size];
    tls::read_exact(tls, &mut payload)?;
    Ok(payload)
}

fn open(addr: SocketAddr) -> Result<TcpStream, String> {
    let tcp = TcpStream::connect_timeout(&addr, TIMEOUT)
        .map_err(|e| format!("cannot reach Wireless debugging at {addr}: {e}"))?;
    tcp.set_read_timeout(Some(TIMEOUT))
        .and(tcp.set_write_timeout(Some(TIMEOUT)))
        .map_err(|e| e.to_string())?;
    Ok(tcp)
}

// ---- ADB transport -----------------------------------------------------------------------

const CNXN: u32 = 0x4e58_4e43;
const STLS: u32 = 0x534c_5453;
const AUTH: u32 = 0x4854_5541;
const OPEN: u32 = 0x4e45_504f;
const OKAY: u32 = 0x5941_4b4f;
const CLSE: u32 = 0x4553_4c43;
const WRTE: u32 = 0x4554_5257;
const VERSION: u32 = 0x0100_0001;
const MAX_DATA: u32 = 256 * 1024;

/// Runs `command` through `sh -c` on the phone (as the shell user) and answers its output.
/// `addr` is the Wireless debugging port (the one shown on the Wireless debugging screen).
pub fn exec(addr: SocketAddr, key_pkcs8: &[u8], command: &str) -> Result<Vec<u8>, String> {
    let mut tcp = open(addr)?;
    write_message(&mut tcp, CNXN, VERSION, MAX_DATA, b"host::\0")?;
    let (cmd, ..) = read_message(&mut tcp)?;
    if cmd == AUTH {
        return Err("Wireless debugging asked for a key it does not know: pair again".into());
    }
    if cmd != STLS {
        return Err(format!("expected STLS from adbd, got {cmd:#x}"));
    }
    write_message(&mut tcp, STLS, 0x0100_0000, 0, &[])?;
    let mut tls =
        tls::connect(tcp, key_pkcs8).map_err(|e| format!("{e} (not paired with this phone?)"))?;
    let (cmd, ..) = read_message(&mut tls)?;
    if cmd != CNXN {
        return Err(format!("expected CNXN from adbd, got {cmd:#x}"));
    }

    const LOCAL: u32 = 1;
    write_message(
        &mut tls,
        OPEN,
        LOCAL,
        0,
        format!("exec:{command}\0").as_bytes(),
    )?;
    let mut output = Vec::new();
    loop {
        let (cmd, remote, _, data) = read_message(&mut tls)?;
        match cmd {
            OKAY => {}
            WRTE => {
                output.extend(data);
                write_message(&mut tls, OKAY, LOCAL, remote, &[])?;
            }
            CLSE => return Ok(output),
            other => return Err(format!("unexpected ADB message {other:#x}")),
        }
    }
}

/// Message header: command, arg0, arg1, data length, data checksum (0: not checked since
/// version 0x01000001), magic (command XOR 0xffffffff); all little-endian u32.
fn write_message(
    w: &mut impl std::io::Write,
    cmd: u32,
    arg0: u32,
    arg1: u32,
    data: &[u8],
) -> Result<(), String> {
    let header = [cmd, arg0, arg1, data.len() as u32, 0, !cmd];
    let bytes: Vec<u8> = header
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .chain(data.iter().copied())
        .collect();
    w.write_all(&bytes)
        .and_then(|_| w.flush())
        .map_err(|e| format!("write: {e}"))
}

fn read_message(r: &mut impl std::io::Read) -> Result<(u32, u32, u32, Vec<u8>), String> {
    let mut header = [0u8; 24];
    r.read_exact(&mut header)
        .map_err(|e| format!("read: {e}"))?;
    let word = |i: usize| u32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
    if word(5) != !word(0) || word(3) > MAX_DATA {
        return Err("corrupt ADB message".into());
    }
    let mut data = vec![0u8; word(3) as usize];
    r.read_exact(&mut data).map_err(|e| format!("read: {e}"))?;
    Ok((word(0), word(1), word(2), data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let mut buf = Vec::new();
        write_message(&mut buf, OPEN, 1, 0, b"exec:id\0").unwrap();
        assert_eq!(&buf[20..24], &(!OPEN).to_le_bytes());
        assert_eq!(
            read_message(&mut &buf[..]).unwrap(),
            (OPEN, 1, 0, b"exec:id\0".to_vec())
        );
        buf[23] ^= 1;
        assert!(read_message(&mut &buf[..]).is_err());
    }
}
