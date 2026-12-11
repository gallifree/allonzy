// Unchained Droid: an on-device MCP server that lets an AI assistant control an Android phone.
// Copyright (C) 2026 Gallifree
// This program is free software: you can redistribute it and/or modify it under the terms of the
// GNU General Public License version 3. It comes WITHOUT ANY WARRANTY. See the LICENSE file.
// SPDX-License-Identifier: GPL-3.0-only

//! TLS 1.3 as adbd expects it: we show a self-signed certificate holding our RSA key (adbd
//! trusts the key it learnt at pairing, not the certificate), and accept any server certificate
//! (adbd's is self-signed too; pairing is what authenticates it).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use ring::rand::SystemRandom;
use ring::signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, ring as provider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};

pub type Tls = StreamOwned<ClientConnection, TcpStream>;

/// Opens TLS on `tcp` with our key (PKCS#8 RSA) and waits for the handshake to finish.
pub fn connect(tcp: TcpStream, key_pkcs8: &[u8]) -> Result<Tls, String> {
    let provider = Arc::new(provider::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyServer(
            provider.signature_verification_algorithms,
        )))
        .with_client_auth_cert(
            vec![certificate(key_pkcs8)?],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pkcs8.to_vec())),
        )
        .map_err(|e| format!("TLS client key: {e}"))?;
    let name = ServerName::try_from("127.0.0.1").unwrap();
    let mut tls = StreamOwned::new(
        ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?,
        tcp,
    );
    while tls.conn.is_handshaking() {
        tls.conn
            .complete_io(&mut tls.sock)
            .map_err(|e| format!("TLS handshake: {e}"))?;
    }
    Ok(tls)
}

pub fn read_exact(tls: &mut Tls, buf: &mut [u8]) -> Result<(), String> {
    tls.read_exact(buf).map_err(|e| format!("read: {e}"))
}

pub fn write_all(tls: &mut Tls, buf: &[u8]) -> Result<(), String> {
    tls.write_all(buf)
        .and_then(|_| tls.flush())
        .map_err(|e| format!("write: {e}"))
}

#[derive(Debug)]
struct AnyServer(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AnyServer {
    fn verify_server_cert(
        &self,
        _: &CertificateDer,
        _: &[CertificateDer],
        _: &ServerName,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not used by adbd".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

/// A minimal self-signed X.509 v3 certificate for our RSA key (CN=Allonzy, 2025–2049).
pub fn certificate(key_pkcs8: &[u8]) -> Result<CertificateDer<'static>, String> {
    let key = RsaKeyPair::from_pkcs8(key_pkcs8).map_err(|e| format!("RSA key: {e}"))?;
    const SHA256_RSA: &[u8] = &[
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b, 0x05, 0x00,
    ];
    const RSA: &[u8] = &[
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
    ];
    let name = der(
        0x30,
        &der(
            0x31,
            &der(
                0x30,
                &[&[0x06, 0x03, 0x55, 0x04, 0x03][..], &der(0x0c, b"Allonzy")].concat(),
            ),
        ),
    );
    let validity = der(
        0x30,
        &[der(0x17, b"250101000000Z"), der(0x17, b"491231235959Z")].concat(),
    );
    let spki = der(
        0x30,
        &[
            der(0x30, RSA),
            der(0x03, &[&[0u8][..], key.public_key().as_ref()].concat()),
        ]
        .concat(),
    );
    let tbs = der(
        0x30,
        &[
            der(0xa0, &der(0x02, &[2])), // v3
            der(0x02, &[1]),             // serial
            der(0x30, SHA256_RSA),
            name.clone(),
            validity,
            name,
            spki,
        ]
        .concat(),
    );
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        &tbs,
        &mut signature,
    )
    .map_err(|_| "RSA signing failed")?;
    Ok(CertificateDer::from(der(
        0x30,
        &[
            tbs,
            der(0x30, SHA256_RSA),
            der(0x03, &[&[0u8][..], &signature].concat()),
        ]
        .concat(),
    )))
}

/// One DER element: tag, length, content.
fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let len = content.len();
    let mut out = vec![tag];
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn der_lengths() {
        assert_eq!(super::der(0x04, &[7; 3]), [0x04, 3, 7, 7, 7]);
        assert_eq!(&super::der(0x04, &[0; 300])[..4], [0x04, 0x82, 0x01, 0x2c]);
    }
}
