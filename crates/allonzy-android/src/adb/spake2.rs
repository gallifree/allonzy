// Unchained Droid: an on-device MCP server that lets an AI assistant control an Android phone.
// Copyright (C) 2026 Gallifree
// This program is free software: you can redistribute it and/or modify it under the terms of the
// GNU General Public License version 3. It comes WITHOUT ANY WARRANTY. See the LICENSE file.
// SPDX-License-Identifier: GPL-3.0-only

//! SPAKE2 over edwards25519, byte-compatible with BoringSSL's `spake25519.cc`, which adbd uses.
//!
//! BoringSSL multiplies M and N by the *integer* password scalar `s'` (the reduced hash plus
//! multiples of the group order, so that `s'` is a multiple of 8), and the private key is `8r`.
//! M and N may have a small-order part, so we compute `[s'/8]([8]M)` and `[r]([8]Q)`: the same
//! points, with scalars that stay valid modulo the group order.

use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use ring::digest::{Context, SHA512, digest};

/// `encoded` values from the comment in BoringSSL's spake25519.cc.
const M: [u8; 32] = hex32("5ada7e4bf6ddd9adb6626d32131c6b5c51a1e347a3478f53cfcf441b88eed12e");
const N: [u8; 32] = hex32("10e3df0ae37d8e7a99b5fe74b44672103dbddcbd06af680d71329a11693bc778");

#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    Alice,
    #[cfg_attr(not(test), allow(dead_code))]
    Bob,
}

pub struct Spake2 {
    role: Role,
    my_name: Vec<u8>,
    their_name: Vec<u8>,
    private: Scalar,
    password_hash: [u8; 64],
    /// `s'/8` modulo the group order.
    password_eighth: Scalar,
    my_msg: [u8; 32],
}

impl Spake2 {
    /// Starts an exchange; [`Spake2::message`] is what to send to the peer. `random` is 64 random bytes.
    pub fn new(
        role: Role,
        my_name: &[u8],
        their_name: &[u8],
        password: &[u8],
        random: [u8; 64],
    ) -> Self {
        let private = Scalar::from_bytes_mod_order_wide(&random);
        let mut password_hash = [0u8; 64];
        password_hash.copy_from_slice(digest(&SHA512, password).as_ref());
        let password_eighth =
            Scalar::from_bytes_mod_order_wide(&password_hash) * Scalar::from(8u8).invert();
        let mine = if role == Role::Alice { M } else { N };
        let mask = password_eighth * point(&mine).unwrap().mul_by_cofactor();
        let my_msg = (EdwardsPoint::mul_base(&(private * Scalar::from(8u8))) + mask)
            .compress()
            .to_bytes();
        Spake2 {
            role,
            my_name: my_name.into(),
            their_name: their_name.into(),
            private,
            password_hash,
            password_eighth,
            my_msg,
        }
    }

    pub fn message(&self) -> [u8; 32] {
        self.my_msg
    }

    /// The 64-byte shared key, or None when the peer's message is not a curve point.
    pub fn finish(&self, their_msg: &[u8]) -> Option<[u8; 64]> {
        let theirs = if self.role == Role::Alice { N } else { M };
        let q = point(their_msg.try_into().ok()?)?
            - self.password_eighth * point(&theirs)?.mul_by_cofactor();
        let shared = (self.private * q.mul_by_cofactor()).compress().to_bytes();
        let mut sha = Context::new(&SHA512);
        let mut add = |data: &[u8]| {
            sha.update(&(data.len() as u64).to_le_bytes());
            sha.update(data);
        };
        if self.role == Role::Alice {
            add(&self.my_name);
            add(&self.their_name);
            add(&self.my_msg);
            add(their_msg);
        } else {
            add(&self.their_name);
            add(&self.my_name);
            add(their_msg);
            add(&self.my_msg);
        }
        add(&shared);
        add(&self.password_hash);
        let mut key = [0u8; 64];
        key.copy_from_slice(sha.finish().as_ref());
        Some(key)
    }
}

fn point(bytes: &[u8; 32]) -> Option<EdwardsPoint> {
    CompressedEdwardsY(*bytes).decompress()
}

const fn hex32(s: &str) -> [u8; 32] {
    let s = s.as_bytes();
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = nibble(s[2 * i]) << 4 | nibble(s[2 * i + 1]);
        i += 1;
    }
    out
}

const fn nibble(c: u8) -> u8 {
    if c <= b'9' { c - b'0' } else { c - b'a' + 10 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_agree_only_with_the_same_password() {
        let (a, b) = (b"adb pair client\0", b"adb pair server\0");
        let alice = Spake2::new(Role::Alice, a, b, b"123456", [1; 64]);
        let bob = Spake2::new(Role::Bob, b, a, b"123456", [2; 64]);
        let key = alice.finish(&bob.message()).unwrap();
        assert_eq!(key, bob.finish(&alice.message()).unwrap());

        let wrong = Spake2::new(Role::Bob, b, a, b"654321", [2; 64]);
        assert_ne!(key, wrong.finish(&alice.message()).unwrap());
        assert!(point(&M).is_some() && point(&N).is_some());
    }
}
