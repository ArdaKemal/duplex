use super::*;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::Engine;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

#[test]
fn semver_parsing_and_ordering() {
    let v010 = Version::parse("v0.1.0").unwrap();
    let v011 = Version::parse("0.1.1").unwrap();
    let v020_rc = Version::parse("0.2.0-rc.1").unwrap();
    let v020 = Version::parse("0.2.0").unwrap();

    assert!(v010 < v011);
    assert!(v011 < v020_rc);
    assert!(v020_rc < v020);
    assert_eq!(v010.to_string(), "0.1.0");
    assert_eq!(v020_rc.to_string(), "0.2.0-rc.1");
    assert!(Version::parse("not-a-version").is_err());
}

#[test]
fn ed25519_manifest_verification_rejects_tampering() {
    let kp = Ed25519KeyPair::generate().unwrap();
    let mut pubkey = [0u8; 32];
    pubkey.copy_from_slice(kp.public_key().as_ref());

    let payload = br#"{"version":"0.2.0"}"#;
    let sig = kp.sign(payload);
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.as_ref());

    verify_ed25519(&pubkey, payload, sig.as_ref()).unwrap();
    verify_ed25519(&pubkey, payload, sig_b64.as_bytes()).unwrap();

    assert!(verify_ed25519(&pubkey, br#"{"version":"0.2.1"}"#, sig.as_ref()).is_err());

    let other = Ed25519KeyPair::generate().unwrap();
    let mut other_pk = [0u8; 32];
    other_pk.copy_from_slice(other.public_key().as_ref());
    assert!(verify_ed25519(&other_pk, payload, sig.as_ref()).is_err());
}

#[test]
fn signed_manifest_check_and_verified_download_end_to_end() {
    let kp = Ed25519KeyPair::generate().unwrap();
    let mut pubkey = [0u8; 32];
    pubkey.copy_from_slice(kp.public_key().as_ref());

    let archive_bytes = b"fake-archive-payload-for-test".to_vec();
    let archive_sha = manifest::sha256_hex(&archive_bytes);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let mut targets = BTreeMap::new();
    targets.insert(
        "x86_64-pc-windows-msvc".to_owned(),
        TargetAsset {
            url: format!("http://{addr}/Duplex-0.2.0.zip"),
            sha256: archive_sha.clone(),
        },
    );
    let manifest_doc = Manifest {
        version: "0.2.0".to_owned(),
        release_url: "https://github.com/ArdaKemal/duplex/releases/tag/v0.2.0".to_owned(),
        targets,
    };
    let manifest_bytes = serde_json::to_vec(&manifest_doc).unwrap();
    let sig_b64 = base64::engine::general_purpose::STANDARD
        .encode(kp.sign(&manifest_bytes).as_ref())
        .into_bytes();

    let server_manifest = manifest_bytes.clone();
    let server_sig = sig_b64.clone();
    let server_archive = archive_bytes.clone();

    let handle = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = [0u8; 2048];
            let n = stream.read(&mut req_buf).unwrap();
            let req = String::from_utf8_lossy(&req_buf[..n]);
            let path = req
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .nth(1)
                .unwrap_or("");
            let body = match path {
                "/latest.json" => &server_manifest,
                "/latest.json.sig" => &server_sig,
                "/Duplex-0.2.0.zip" => &server_archive,
                _ => {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    continue;
                }
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        }
    });

    let cfg = Config {
        current_version: "0.1.0".to_owned(),
        target: "x86_64-pc-windows-msvc".to_owned(),
        manifest_url: format!("http://{addr}/latest.json"),
        public_key: Some(pubkey),
    };

    let outcome = check(&cfg).unwrap();
    let CheckOutcome::Available(release) = outcome else {
        panic!("expected Available, got {outcome:?}");
    };
    assert_eq!(release.version, Version::parse("0.2.0").unwrap());

    let tmp = tempfile::tempdir().unwrap();
    let mut progress_seen = false;
    let downloaded = download_and_verify(&release, tmp.path(), |bytes, total| {
        if bytes > 0 {
            progress_seen = true;
        }
        assert_eq!(total, Some(archive_bytes.len() as u64));
    })
    .unwrap();
    assert!(progress_seen);
    assert_eq!(fs::read(downloaded).unwrap(), archive_bytes);

    handle.join().unwrap();
}

#[test]
fn single_binary_extraction_from_zip_and_tar_gz() {
    let tmp = tempfile::tempdir().unwrap();

    // Zip with binary + extra file
    let zip_path = tmp.path().join("Duplex-0.2.0.zip");
    {
        let file = fs::File::create(&zip_path).unwrap();
        let mut w = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file("LICENSE", opts).unwrap();
        w.write_all(b"MIT").unwrap();
        w.start_file("Duplex.exe", opts).unwrap();
        w.write_all(b"MZ-new-binary").unwrap();
        w.finish().unwrap();
    }
    let out_exe = tmp.path().join("extracted.exe");
    install::extract_single_binary(&zip_path, "Duplex.exe", &out_exe).unwrap();
    assert_eq!(fs::read(&out_exe).unwrap(), b"MZ-new-binary");

    // Tar.gz with nested bin/Duplex
    let tar_path = tmp.path().join("Duplex-0.2.0.tar.gz");
    {
        let file = fs::File::create(&tar_path).unwrap();
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(gz);
        let payload = b"ELF-new-binary";
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, "Duplex-0.2.0/bin/Duplex", &payload[..])
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
    }
    let out_elf = tmp.path().join("extracted-elf");
    install::extract_single_binary(&tar_path, "Duplex", &out_elf).unwrap();
    assert_eq!(fs::read(&out_elf).unwrap(), b"ELF-new-binary");
}

#[test]
fn dev_build_detection() {
    let cap = install::detect_capability_for(
        &std::path::Path::new("repo").join("target").join("release").join("Duplex"),
        false,
    );
    assert_eq!(cap, InstallCapability::DevBuild);

    let cap_dbg = install::detect_capability_for(
        std::path::Path::new("C:\\Program Files\\Duplex\\Duplex.exe"),
        true,
    );
    assert_eq!(cap_dbg, InstallCapability::DevBuild);
}
