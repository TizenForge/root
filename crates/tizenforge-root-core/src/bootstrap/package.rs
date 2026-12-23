use crate::bootstrap::crypto::RsaSigner;
use crate::bootstrap::{Result, package_error};
use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use std::io::Write;

/// The `passwd` view of the launch package.
pub const PASSWD: &[u8] = b"owner:x:0:0:owner:/home/owner:/bin/sh\n";

/// A signed launch package for the TV appinstall path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// The SPKI public key in PEM.
    pub public_pem: Vec<u8>,
    /// The `passwd` view of the launch package.
    pub passwd: Vec<u8>,
    /// The gzip-compressed ustar archive with `launch.sh`.
    pub archive: Vec<u8>,
    /// The RSA PKCS#1 v1.5 SHA-256 signature of the archive.
    pub signature: Vec<u8>,
}

/// Builds a signed launch package around `launch` with a fresh RSA-2048 key.
pub fn build_package(launch: &[u8]) -> Result<Package> {
    let signer = RsaSigner::generate()?;
    build_package_with_signer(launch, &signer)
}

/// Builds a signed launch package around `launch` with `signer`.
pub fn build_package_with_signer(launch: &[u8], signer: &RsaSigner) -> Result<Package> {
    let archive = tar_gz(&[("launch.sh", launch, 0o700)])?;
    let signature = signer.sign(&archive)?;
    Ok(Package {
        public_pem: signer.public_pem().to_vec(),
        passwd: PASSWD.to_vec(),
        archive,
        signature,
    })
}

fn tar_gz(entries: &[(&str, &[u8], u32)]) -> Result<Vec<u8>> {
    let mut tar = Vec::new();
    for &(name, data, mode) in entries {
        tar.extend_from_slice(&tar_header(name, data.len(), mode, 0)?);
        tar.extend_from_slice(data);
        let padding = (512 - data.len() % 512) % 512;
        tar.resize(tar.len() + padding, 0);
    }
    tar.resize(tar.len() + 1024, 0);

    let encoder = GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), Compression::default());
    let mut encoder: GzEncoder<Vec<u8>> = encoder;
    encoder.write_all(&tar)?;
    encoder.finish().map_err(crate::bootstrap::Error::from)
}

fn tar_header(name: &str, size: usize, mode: u32, mtime: u64) -> Result<[u8; 512]> {
    let mut header = [0u8; 512];
    let name = name.as_bytes();
    if name.len() >= 100 {
        return Err(package_error(format!("tar name is too long: {name:?}")));
    }
    header[..name.len()].copy_from_slice(name);
    put_octal(&mut header[100..108], mode.into())?;
    put_octal(&mut header[108..116], 0)?;
    put_octal(&mut header[116..124], 0)?;
    put_octal(&mut header[124..136], size as u64)?;
    put_octal(&mut header[136..148], mtime)?;
    header[148..156].fill(b' ');
    header[156] = b'0';
    header[257..262].copy_from_slice(b"ustar");
    header[262] = 0;
    header[263..265].copy_from_slice(b"00");
    let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    put_octal(&mut header[148..155], sum.into())?;
    header[155] = b' ';
    Ok(header)
}

fn put_octal(field: &mut [u8], value: u64) -> Result<()> {
    let digits = field.len() - 1;
    let text = format!("{value:o}");
    if text.len() > digits {
        return Err(package_error(format!("tar octal field overflow: {value}")));
    }
    field[..digits].fill(b'0');
    field[digits] = 0;
    let start = digits - text.len();
    field[start..digits].copy_from_slice(text.as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use sha2::{Digest, Sha256};
    use std::io::Read;

    fn octal(field: &[u8]) -> u64 {
        let text = std::str::from_utf8(field).unwrap();
        u64::from_str_radix(text.trim_matches(|c: char| c == '\0' || c == ' '), 8).unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn a_launch_archive_is_a_ustar_gzip_with_one_file() {
        let launch = b"#!/bin/sh\necho hi\n";
        let archive = tar_gz(&[("launch.sh", launch, 0o700)]).unwrap();
        assert_eq!(&archive[..2], &[0x1f, 0x8b]);
        let mut tar = Vec::new();
        GzDecoder::new(&archive[..]).read_to_end(&mut tar).unwrap();
        assert_eq!(&tar[..9], b"launch.sh");
        assert_eq!(octal(&tar[100..108]), 0o700);
        assert_eq!(octal(&tar[108..116]), 0);
        assert_eq!(octal(&tar[116..124]), 0);
        assert_eq!(octal(&tar[124..136]), launch.len() as u64);
        assert_eq!(octal(&tar[136..148]), 0);
        assert_eq!(octal(&tar[148..156]), {
            let mut sum = 0u64;
            for (i, &byte) in tar[..512].iter().enumerate() {
                sum += if (148..156).contains(&i) {
                    u32::from(b' ')
                } else {
                    u32::from(byte)
                } as u64;
            }
            sum
        });
        assert_eq!(&tar[257..263], b"ustar\0");
        assert_eq!(&tar[263..265], b"00");
        assert_eq!(&tar[512..512 + launch.len()], launch);
        assert!(tar[512 + launch.len()..1024].iter().all(|&b| b == 0));
        assert_eq!(tar.len(), 1024 + 1024);
        let digest = hex(&Sha256::digest(&tar));
        assert_eq!(
            digest,
            "365712dc2698a96382cac7910e3866267bb4d589de112f30cd2ab1944fc356a1"
        );
    }

    #[test]
    fn the_passwd_view_has_root_owner() {
        assert_eq!(PASSWD, b"owner:x:0:0:owner:/home/owner:/bin/sh\n");
    }
}
