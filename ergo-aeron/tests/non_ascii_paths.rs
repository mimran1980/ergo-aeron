//! Directories with a space and a letter that is not ASCII, as in the home folder of many users.
//! Windows gives Aeron's C code such paths in the code page of the computer, not in UTF-8. So the
//! test uses a letter of that code page. The Japanese, Chinese and Korean ones refuse such a path.

use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::{
    Aeron, AeronCError, AeronCnc, AeronCncMetadata, AeronContext, AeronDriver, AeronDriverContext, IntoCString,
};
use std::path::Path;
use std::time::Duration;

#[cfg(windows)]
fn code_page() -> u32 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetACP() -> u32;
    }
    // SAFETY: it takes no arguments.
    unsafe { GetACP() }
}

#[cfg(not(windows))]
fn code_page() -> u32 {
    65001 // UTF-8
}

fn is_refused<T>(result: Result<T, AeronCError>) -> bool {
    let error = result.map_err(AeronCError::capture_errmsg).err();
    error.is_some_and(|error| error.message().unwrap_or_default().contains("code page"))
}

/// One test, because it changes the environment of its process before anything else reads it.
#[test]
fn a_driver_and_a_client_meet_in_a_non_ascii_directory() -> Result<(), Box<dyn std::error::Error>> {
    let page = code_page();
    let letter = match page {
        932 => "表",
        936 | 950 => "中",
        949 => "한",
        874 => "ก",
        1251 => "ж",
        1253 => "λ",
        1255 => "א",
        _ => "é",
    };
    let root = std::env::temp_dir().join(format!("ergo-aeron {letter} {}", std::process::id()));
    std::fs::create_dir(&root)?;
    // Aeron's own call, because on Windows C does not see what Rust removes from the environment
    Aeron::properties_buffer_load(c"aeron.dir=\n")?;
    // SAFETY: the only test of this binary runs before any other thread of it reads the environment.
    unsafe {
        // Aeron names the default directory after these: the user on Linux, both on macOS, TMP on Windows
        for name in ["TMPDIR", "TMP"] {
            std::env::set_var(name, &root);
        }
        std::env::set_var("USER", format!("user {letter}"));
    }

    if matches!(page, 932 | 936 | 949 | 950) {
        assert!(is_refused(AeronDriver::new(&AeronDriverContext::new()?)));
        assert!(is_refused(Aeron::new(&AeronContext::new()?)));
        std::fs::remove_dir_all(&root)?;
        return Ok(());
    }

    // The default directory
    let driver = EmbeddedDriver::launch()?;
    assert!(driver.dir().contains(letter), "{}", driver.dir());
    assert!(Path::new(driver.dir()).is_absolute(), "{}", driver.dir());
    assert!(Path::new(driver.dir()).join("cnc.dat").exists(), "{}", driver.dir());
    drop(Aeron::connect_dir(driver.dir())?);
    drop(driver);

    // A directory of the application's choice, through every call that takes or returns it
    let name = format!("driver {letter}");
    let chosen = root.join(&name).to_string_lossy().into_owned();
    let dir = chosen.as_str().into_c_string();
    let driver = EmbeddedDriver::launch_with(|context| context.set_dir(&dir).map(|_| ()))?;
    assert_eq!(driver.dir(), chosen);
    assert!(Path::new(&chosen).join("cnc.dat").exists());
    let context = AeronContext::new()?;
    context.set_dir(&dir)?;
    assert_eq!(context.get_dir_owned(), chosen);
    context.with_dir(|text| assert_eq!(text, chosen));
    let client = Aeron::new(&context)?;
    client.start()?;
    client.add_publication(c"aeron:ipc", 1001, Duration::from_secs(10))?;
    assert!(Aeron::is_driver_active(&dir, Duration::from_secs(10)));
    let pid = i64::from(std::process::id());
    assert_eq!(AeronCncMetadata::read_from_file(&dir, |cnc| cnc.pid())?, Some(pid));
    let cnc = AeronCnc::open(&dir)?;
    assert!(cnc.filename().starts_with(&chosen), "{}", cnc.filename());
    #[cfg(feature = "internals")]
    {
        let resolved = Aeron::realpath(&dir, &mut [0; 4096])?;
        assert!(resolved.ends_with(&name), "{resolved}");
        // C names the directory in the error, because it exists already
        Aeron::mkdir_recursive(&dir, 0o777).unwrap_err();
        assert!(Aeron::errmsg_owned().contains(&chosen), "{}", Aeron::errmsg_owned());
        Aeron::with_errmsg(|message| assert!(message.contains(&chosen), "{message}"));
    }
    drop((cnc, client, context, driver));

    if page != 65001 {
        // No code page for one byte has these letters
        let foreign = root.join("日本").to_string_lossy().into_owned();
        let context = AeronDriverContext::new()?;
        context.set_dir(&dir)?;
        context.set_dir_delete_on_shutdown(true)?;
        let error = context.set_dir(&foreign.as_str().into_c_string()).unwrap_err();
        let message = error.message().unwrap_or_default();
        assert!(message.contains(&foreign) && message.contains("code page"), "{message}");
        // The context keeps its old directory, which may be another driver's
        assert_eq!(context.get_dir_owned(), chosen);
        assert!(!context.get_dir_delete_on_shutdown());
    }
    std::fs::remove_dir_all(&root)?;
    Ok(())
}
