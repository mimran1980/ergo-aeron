//! A driver binary run as an operator runs it, shared by the `aeronmd` and `media_driver` tests.

use ergo_aeron::{Aeron, AeronCncMetadata, AeronContext, IntoCString};
use std::error::Error;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub type TestResult = Result<(), Box<dyn Error>>;

/// Set by the properties file; a client reads it back from the driver.
pub const IPC_TERM_LENGTH: usize = 131_072;

/// Holds the driver's directory, its properties file and the error logs it saves beside its
/// directory. Removed on drop.
struct Files(PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A running driver binary in a private directory, killed and cleaned up on drop. The directory
/// comes from `-Daeron.dir` and the term length from a properties file, so a client that sees
/// them proves both reached the driver.
pub struct Driver {
    binary: String,
    args: Vec<String>,
    child: Child,
    pub dir: PathBuf,
    _files: Files,
}

impl Driver {
    pub fn start(binary: &str, extra_args: &[&str]) -> Result<Self, Box<dyn Error>> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // As in the home folder of many users: a space, and a letter that is not ASCII where Windows'
        // code page lets Aeron use one
        let accepted = AeronContext::new()?.set_dir(c"tést").is_ok();
        let root = std::env::temp_dir().join(format!(
            "ergo-aeron driver {}-{}-{}",
            if accepted { "tést" } else { "test" },
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // `Files` deletes the folder, so it gets one that this call has made
        std::fs::create_dir(&root)?;
        let files = Files(root);
        let dir = files.0.join("aeron");
        let properties = files.0.join("driver.properties");
        std::fs::write(
            &properties,
            format!("# properties file\naeron.ipc.term.buffer.length={IPC_TERM_LENGTH}\n"),
        )?;
        // The last `-D` wins, so `extra_args` can override these two
        let mut args = vec![
            format!("-Daeron.dir={}", dir.display()),
            "-Daeron.dir.delete.on.shutdown=true".into(),
        ];
        args.extend(extra_args.iter().map(ToString::to_string));
        args.push(properties.display().to_string());
        let child = spawn(binary, &args, Stdio::null())?;
        let driver = Self {
            binary: binary.into(),
            args,
            child,
            dir,
            _files: files,
        };
        driver.wait_for_cnc()?;
        Ok(driver)
    }

    /// Kills the driver with SIGKILL, as an out-of-memory kill does. Its directory stays behind.
    #[allow(dead_code)] // each test file compiles this module and only `restart` calls this
    pub fn kill(&mut self) -> TestResult {
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }

    /// Starts the killed driver again, once, and returns what it printed when it refused. Fails if
    /// it stays up.
    #[allow(dead_code)] // as `kill`
    pub fn start_too_soon(&mut self) -> Result<(ExitStatus, String), Box<dyn Error>> {
        self.child = spawn(&self.binary, &self.args, Stdio::piped())?;
        let status = self.wait_for_exit()?;
        let mut printed = Vec::new();
        if let Some(mut stderr) = self.child.stderr.take() {
            stderr.read_to_end(&mut printed)?;
        }
        // On Windows C prints paths in the code page, where the test's letters are as in Latin-1
        let printed = String::from_utf8(printed)
            .unwrap_or_else(|error| error.as_bytes().iter().map(|&byte| char::from(byte)).collect());
        Ok((status, printed))
    }

    /// Starts the killed driver in the same directory, again and again until it stays up, as
    /// Kubernetes does. Returns when it started the one that did. The dead driver's CnC file still
    /// shows a recent heartbeat, so this waits for another start time in it. The process id would not
    /// do: Windows soon gives a dead driver's id to a new process.
    #[allow(dead_code)] // as `kill`
    pub fn start_again(&mut self) -> Result<Instant, Box<dyn Error>> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let dir = self.dir.to_string_lossy().into_c_string();
        let start_time = || AeronCncMetadata::read_from_file(&dir, |cnc| cnc.start_timestamp());
        let dead = start_time()?;
        let mut started = Instant::now();
        self.child = spawn(&self.binary, &self.args, Stdio::null())?;
        while start_time()?.is_none_or(|time| Some(time) == dead) {
            if Instant::now() > deadline {
                return Err("the driver did not start again".into());
            }
            if self.child.try_wait()?.is_some() {
                started = Instant::now();
                self.child = spawn(&self.binary, &self.args, Stdio::null())?;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.wait_for_cnc()?;
        Ok(started)
    }

    /// The CnC file appears before its header is written, so wait for a driver heartbeat.
    fn wait_for_cnc(&self) -> TestResult {
        let dir = self.dir.to_string_lossy().into_c_string();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.dir.join("cnc.dat").exists() || !Aeron::is_driver_active(&dir, Duration::from_secs(5)) {
            if Instant::now() > deadline {
                return Err("the driver did not start".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// Connects a client, checks that it sees the settings from `-D` and the properties file,
    /// and closes it again.
    pub fn check_client_connects(&self) -> TestResult {
        let context = AeronContext::new()?;
        context.set_dir(&self.dir.to_string_lossy().into_c_string())?;
        context.set_driver_timeout(Duration::from_secs(10))?;
        let aeron = Aeron::new(&context)?;
        aeron.start()?;
        let publication = aeron.add_publication(c"aeron:ipc", 1001, Duration::from_secs(10))?;
        assert_eq!(publication.term_buffer_length()?, IPC_TERM_LENGTH);
        Ok(())
    }

    /// Asks the driver to stop, as ops tooling does.
    pub fn request_termination(&self) -> TestResult {
        AeronContext::request_driver_termination(&self.dir.to_string_lossy().into_c_string(), b"token")?;
        Ok(())
    }

    /// Sends Ctrl+Break, the only way on Windows to ask one other process to stop.
    #[cfg(windows)]
    #[allow(dead_code)] // each test file compiles this module and only `media_driver` calls this
    pub fn signal(&self, _name: &str) -> TestResult {
        unsafe extern "system" {
            fn GenerateConsoleCtrlEvent(event: u32, process_group: u32) -> i32;
        }
        const CTRL_BREAK_EVENT: u32 = 1;
        // SAFETY: the call takes two integers. `spawn` gave the driver a process group of its own.
        if unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, self.child.id()) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }

    /// Sends a signal such as `TERM`, as Kubernetes and systemd do.
    #[cfg(unix)]
    pub fn signal(&self, name: &str) -> TestResult {
        let sent = Command::new("kill")
            .arg(format!("-{name}"))
            .arg(self.child.id().to_string())
            .status()?;
        assert!(sent.success(), "kill -{name} failed: {sent}");
        Ok(())
    }

    pub fn is_running(&mut self) -> Result<bool, Box<dyn Error>> {
        Ok(self.child.try_wait()?.is_none())
    }

    pub fn wait_for_exit(&mut self) -> Result<ExitStatus, Box<dyn Error>> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() > deadline {
                return Err("the driver did not exit".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn(binary: &str, args: &[String], stderr: Stdio) -> std::io::Result<Child> {
    let mut command = Command::new(binary);
    command
        .env_remove("AERON_DIR")
        .args(args)
        .stdout(Stdio::null())
        .stderr(stderr);
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NEW_PROCESS_GROUP);
    }
    command.spawn()
}

/// Runs `binary` on a properties file with a line that has no `=`.
pub fn malformed_properties_file(binary: &str) -> Result<(ExitStatus, String, String), Box<dyn Error>> {
    let path = std::env::temp_dir().join(format!("ergo-aeron-driver-malformed-{}.properties", std::process::id()));
    std::fs::write(&path, "noequals\n")?;
    let result = run(binary, &[&path.to_string_lossy()]);
    std::fs::remove_file(&path)?;
    result
}

/// Runs `binary` with `args` to completion and returns its status, stdout and stderr. Kills it
/// after 30 seconds, for a driver that starts where the test expects a failure.
pub fn run(binary: &str, args: &[&str]) -> Result<(ExitStatus, String, String), Box<dyn Error>> {
    let child = Command::new(binary)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let id = child.id().to_string();
    let (running, finished) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if finished.recv_timeout(Duration::from_secs(30)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            let _ = if cfg!(windows) {
                Command::new("taskkill").args(["/F", "/PID", &id]).status()
            } else {
                Command::new("kill").args(["-KILL", &id]).status()
            };
        }
    });
    let output = child.wait_with_output();
    drop(running);
    watchdog.join().map_err(|_| "the watchdog panicked")?;
    let output = output?;
    Ok((
        output.status,
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
    ))
}
