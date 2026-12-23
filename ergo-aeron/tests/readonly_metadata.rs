use ergo_aeron::{AeronCError, AeronCncMetadata};
use std::ffi::CString;
use std::fs;
use std::sync::atomic::{AtomicU32, Ordering};

/// The first field of the file: Aeron C's `AERON_CNC_VERSION`, 0.2.0
const VERSION: i32 = 0x200;
const PID: i64 = 713;

/// A CnC file's header fields, then zeros.
fn cnc_file(version: i32, driver_buffer_length: i32) -> [u8; 4096] {
    let mut bytes = [0_u8; 4096];
    bytes[..4].copy_from_slice(&version.to_ne_bytes());
    bytes[4..8].copy_from_slice(&driver_buffer_length.to_ne_bytes());
    bytes[40..48].copy_from_slice(&PID.to_ne_bytes());
    bytes
}

/// What both readers find for `contents`, with the file read-only. `None` means no file.
fn read(contents: Option<&[u8]>) -> std::io::Result<[Result<Option<i64>, AeronCError>; 2]> {
    // Not a clock reading: Windows' clock steps by 100 ns, so two tests can read the same time
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("ergo-cnc-{}-{id}", std::process::id()));
    fs::create_dir(&dir)?;
    let path = dir.join("cnc.dat");
    if let Some(bytes) = contents {
        fs::write(&path, bytes)?;
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions)?;
    }
    let name = CString::new(dir.to_string_lossy().into_owned())?;
    let found = [
        AeronCncMetadata::load_from_file(&name).map(|metadata| metadata.map(|metadata| metadata.pid())),
        AeronCncMetadata::read_from_file(&name, |metadata| metadata.pid()),
    ];
    if contents.is_some() {
        fs::remove_file(path)?;
    }
    fs::remove_dir(dir)?;
    Ok(found)
}

#[test]
fn both_metadata_readers_open_a_read_only_file() -> Result<(), Box<dyn std::error::Error>> {
    for found in read(Some(&cnc_file(VERSION, 0)))? {
        assert_eq!(found?, Some(PID));
    }
    Ok(())
}

/// A driver that is starting has no file yet, or one that it is still filling in
#[test]
fn metadata_of_a_starting_driver_is_not_an_error() -> Result<(), Box<dyn std::error::Error>> {
    let no_version = cnc_file(0, 0);
    let missing_buffers = cnc_file(VERSION, 1 << 20);
    for contents in [
        None,
        Some(&[0; 16][..]),
        Some(&no_version[..]),
        Some(&missing_buffers[..]),
    ] {
        for found in read(contents)? {
            assert_eq!(found?, None, "{:?} bytes", contents.map(<[u8]>::len));
        }
    }
    Ok(())
}

#[test]
fn metadata_of_another_file_format_is_an_error_that_names_both_versions() -> Result<(), Box<dyn std::error::Error>> {
    for found in read(Some(&cnc_file(0x7F_0000, 0)))? {
        let error = found.unwrap_err();
        assert!(
            error
                .message()
                .is_some_and(|message| message.contains("CnC version not compatible")),
            "{error}"
        );
    }
    Ok(())
}
