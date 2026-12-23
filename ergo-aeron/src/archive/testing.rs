use crate::IntoCString;
use crate::{
    Aeron, AeronArchive, AeronArchiveContext, AeronArchiveError, AeronArchiveErrorCode, AeronCError, AeronContext,
    AeronErrorType, RecordingPos, RecordingProgress, RecordingState,
};
use log::{error, info};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{fs, io};

/// Check whether the test is running under Valgrind, used to scale Rust-side
/// timeouts that would otherwise fire before their C counterpart finishes.
pub(crate) fn running_under_valgrind() -> bool {
    std::env::var_os("ERGO_AERON_VALGRIND").is_some()
}

/// Returns `base_secs` as a `Duration`, scaled by 3 under Valgrind, the multiplier the client uses for driver and liveness timeouts.
pub(crate) fn valgrind_timeout(base_secs: u64) -> Duration {
    if running_under_valgrind() {
        Duration::from_secs(base_secs.saturating_mul(3))
    } else {
        Duration::from_secs(base_secs)
    }
}

/// Repeats `offer` until the log takes the message. Fails the test on an error that a retry cannot
/// fix, or after 30 s.
#[cfg(test)]
pub(crate) fn offer_until_sent(mut offer: impl FnMut() -> Result<i64, crate::AeronOfferError>) {
    let deadline = Instant::now() + valgrind_timeout(30);
    while let Err(refused) = offer() {
        assert!(refused.is_retryable() && Instant::now() < deadline, "{refused:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The repository's Aeron tree, whose Gradle build provides the Java archive driver's jars. It
/// exists only in a checkout of the repository, never in a crates.io install.
const AERON_TREE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ergo-aeron-src/aeron");

/// Names the `aeron-all-<version>.jar` to run the archive from. With it set, nothing reads
/// `AERON_TREE`, takes the build lock or runs Gradle.
const JAR_VAR: &str = "ERGO_AERON_ARCHIVE_JAR";

#[cfg(test)]
static ARCHIVE_PROCESSES: Mutex<Vec<std::sync::Weak<Mutex<Child>>>> = Mutex::new(Vec::new());

/// Aeron's Java Archive and its media driver in a child process, for tests and examples.
///
/// Dropping it stops the process and removes the directories it made, never one that you named.
pub struct EmbeddedArchiveMediaDriverProcess {
    child: Arc<Mutex<Child>>,
    #[cfg(test)]
    args: Vec<String>,
    /// Dropped after [`Drop::drop`] has stopped the process
    _own_dirs: OwnDirs,
    aeron_dir: String,
    archive_dir: String,
    control_request_channel: String,
    control_response_channel: String,
    recording_events_channel: String,
}

impl EmbeddedArchiveMediaDriverProcess {
    /// Starts an Archive with its media driver, from the jar that [`Self::aeron_all_jar`] finds.
    /// Java must be on `PATH`.
    ///
    /// It makes a new directory inside `driver_root` for the driver's files and one inside
    /// `archive_root` for the recordings, and creates the roots if needed. They can be the same, or
    /// for example shared memory and a disk. Read the paths with [`Self::aeron_dir`] and
    /// [`Self::archive_dir`]. Dropping the returned guard stops the process and removes the new
    /// directories. Nothing else in the roots is touched.
    ///
    /// The channels are the Archive's control request, control response and recording events
    /// channels. The process may still be starting when this returns: [`Self::archive_connect`]
    /// waits for it.
    ///
    /// Spies do not count as a connection, which is Aeron's default: to publish to a recorded UDP
    /// channel before a receiver joins, add `ssc=true` to it. Its client and image liveness
    /// timeouts (60 s) and publication unblock timeout (65 s) are longer than Aeron's.
    ///
    /// To see the driver's and Archive's events, run the test with
    /// `JAVA_TOOL_OPTIONS="-Daeron.event.log=admin -Daeron.event.archive.log=all"`.
    ///
    /// # Errors
    ///
    /// A root is not UTF-8 text or cannot be written, there is no jar, or Java did not start.
    ///
    /// # Example
    /// ```
    /// use ergo_aeron::testing::EmbeddedArchiveMediaDriverProcess;
    /// # fn main() -> std::io::Result<()> {
    /// let process = EmbeddedArchiveMediaDriverProcess::start_in(
    ///     std::env::temp_dir(),
    ///     std::env::temp_dir(),
    ///     "aeron:udp?endpoint=localhost:8010",
    ///     "aeron:udp?endpoint=localhost:8011",
    ///     "aeron:udp?endpoint=localhost:8012",
    /// )?;
    /// println!("connect clients to {}", process.aeron_dir());
    /// # Ok(()) }
    /// ```
    pub fn start_in(
        driver_root: impl AsRef<Path>,
        archive_root: impl AsRef<Path>,
        control_request_channel: &str,
        control_response_channel: &str,
        recording_events_channel: &str,
    ) -> io::Result<Self> {
        Self::start_process(
            [driver_root.as_ref(), archive_root.as_ref()],
            [
                control_request_channel,
                control_response_channel,
                recording_events_channel,
            ],
            None,
            &[],
        )
    }

    /// The media driver directory, for [`Aeron::connect_dir`] or [`AeronContext::set_dir`].
    pub fn aeron_dir(&self) -> &str {
        &self.aeron_dir
    }

    /// The directory that holds the recordings and the catalog.
    pub fn archive_dir(&self) -> &str {
        &self.archive_dir
    }

    /// The channel for control requests.
    pub fn control_request_channel(&self) -> &str {
        &self.control_request_channel
    }

    /// The channel for control responses.
    pub fn control_response_channel(&self) -> &str {
        &self.control_response_channel
    }

    /// The channel for recording events.
    pub fn recording_events_channel(&self) -> &str {
        &self.recording_events_channel
    }

    /// Returns the path of the `aeron-all-<version>.jar` the archive runs from.
    ///
    /// `ERGO_AERON_ARCHIVE_JAR` names the jar directly. This is the way to use the helper from
    /// crates.io, where no Aeron tree exists.
    ///
    /// Without it, the repository's Aeron tree supplies the jar. Gradle builds it unless a completed
    /// build exists. Set `ERGO_AERON_TEST_JAR_DIR` to a completed `aeron-all/build` directory to
    /// reuse a read-only build. Its revision marker must match the checked-out Aeron commit.
    ///
    /// # Errors
    /// Returns an error if `ERGO_AERON_ARCHIVE_JAR` is not a file, if there is neither it nor an
    /// Aeron tree, if the supplied build is incomplete or stale, or if Gradle fails.
    pub fn aeron_all_jar() -> io::Result<PathBuf> {
        if let Some(jar) = std::env::var_os(JAR_VAR) {
            let jar = PathBuf::from(jar);
            return if jar.is_file() {
                Ok(jar)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{JAR_VAR} is {}, which is not a file", jar.display()),
                ))
            };
        }
        let cached = std::env::var_os("ERGO_AERON_TEST_JAR_DIR");
        let build = match &cached {
            Some(dir) => PathBuf::from(dir),
            None => Path::new(AERON_TREE).join("aeron-all").join("build"),
        };
        let version = fs::read_to_string(Path::new(AERON_TREE).join("version.txt")).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("no Aeron source tree at {AERON_TREE} (set {JAR_VAR} to an aeron-all jar): {e}"),
            )
        })?;
        let version = version.trim();
        let jar = build.join("libs").join(format!("aeron-all-{version}.jar"));
        // Written only after Gradle succeeds: a jar alone may be half-written or from a killed build.
        let ready = build.join(format!("ergo-aeron-ready-{version}"));
        // Doctests and test binaries run as parallel processes, and two Gradle builds in one tree
        // break each other, so a lock is taken before any check. It sits at the workspace root,
        // outside what Gradle `clean` deletes, so a held lock is never unlinked and recreated.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(concat!(env!("CARGO_MANIFEST_DIR"), "/../.ergo-aeron-jars.lock"))?;
        lock.lock()?;
        // A SNAPSHOT version names many revisions, so the marker records the tree's commit
        let revision = Self::marker_revision(Path::new(AERON_TREE));
        if !Self::jar_is_ready(&ready, &jar, revision.as_deref()) {
            if cached.is_some() {
                return Err(io::Error::other(format!(
                    "missing or stale Aeron test build at {}",
                    build.display()
                )));
            }
            // A rebuild cut short must not leave the old marker vouching for a half-written jar.
            match fs::remove_file(&ready) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            let gradle = if cfg!(target_os = "windows") {
                Path::new(AERON_TREE).join("gradlew.bat")
            } else {
                PathBuf::from("./gradlew")
            };
            info!("running {} in {}", gradle.display(), AERON_TREE);
            let status = Command::new(&gradle)
                .current_dir(AERON_TREE)
                .args([":aeron-samples:jar", ":aeron-archive:jar", ":aeron-all:build"])
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "Gradle failed building Aeron's jars: {status}"
                )));
            }
            if !jar.exists() {
                return Err(io::Error::other(format!(
                    "Gradle succeeded but {} is missing",
                    jar.display()
                )));
            }
            if let Some(revision) = &revision {
                fs::write(&ready, revision)?;
            }
        }
        Ok(jar)
    }

    /// The marker key for `tree`, read without running git (test containers often lack it): the
    /// commit of a detached `HEAD` (the submodule's state), empty for a tree without `.git`, and
    /// `None` for anything else, such as a branch checkout, so its jar is rebuilt every time
    /// (Gradle skips up-to-date work).
    /// shortcut: an export (no `.git`) unpacked over an older one's build outputs keeps the old
    /// jar; stamp a revision into exports if they are ever reused in place.
    fn marker_revision(tree: &Path) -> Option<Vec<u8>> {
        let dot_git = tree.join(".git");
        let git_dir = match fs::read_to_string(&dot_git) {
            // A submodule's `.git` is a `gitdir: <path>` file
            Ok(link) => tree.join(link.trim().strip_prefix("gitdir: ")?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(Vec::new()),
            Err(_) if dot_git.is_dir() => dot_git,
            Err(_) => return None,
        };
        let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
        let commit = head.trim();
        (commit.len() >= 40 && commit.bytes().all(|b| b.is_ascii_hexdigit())).then(|| commit.as_bytes().to_vec())
    }

    /// The jar exists and the marker was written for this Aeron revision.
    fn jar_is_ready(ready: &Path, jar: &Path, revision: Option<&[u8]>) -> bool {
        revision.is_some_and(|revision| jar.exists() && fs::read(ready).is_ok_and(|marker| marker == revision))
    }

    /// An archive context on `aeron` with this archive's control request, control response
    /// and recording events channels. Its message timeout is 60 s, not Aeron's 10 s, because
    /// Aeron applies it to the connect too and a Java archive started a moment ago can be slower
    /// than that to answer.
    ///
    /// # Errors
    ///
    /// Returns the Aeron error if the context cannot be created or rejects a setting.
    pub fn archive_context(&self, aeron: &Aeron) -> Result<AeronArchiveContext, AeronCError> {
        let context = AeronArchiveContext::new()?;
        context.set_aeron(aeron)?;
        context.set_message_timeout(valgrind_timeout(60))?;
        context.set_control_request_channel(&self.control_request_channel.as_str().into_c_string())?;
        context.set_control_response_channel(&self.control_response_channel.as_str().into_c_string())?;
        context.set_recording_events_channel(&self.recording_events_channel.as_str().into_c_string())?;
        Ok(context)
    }

    /// Connects a new client and an archive client to this process, and retries for up to 30 s
    /// while it starts.
    ///
    /// # Errors
    ///
    /// The Archive did not answer in time. The error carries the last failure.
    pub fn archive_connect(&self) -> Result<(AeronArchive, Aeron), io::Error> {
        let start = Instant::now();
        let deadline = valgrind_timeout(30);
        loop {
            let error = match self.try_archive_connect() {
                Ok((archive, aeron)) => {
                    info!(
                        "aeron archive media driver is up [connected with archive id {}]",
                        archive.get_archive_id()
                    );
                    return Ok((archive, aeron));
                }
                Err(error) => error.capture_errmsg(),
            };
            // Its own message is on stderr, which it shares with this process.
            if let Some(status) = self.lock_child().try_wait()? {
                return Err(io::Error::other(format!(
                    "Java Archive exited before connecting ({status})"
                )));
            }
            if start.elapsed() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("cannot connect to the Archive: {error}"),
                ));
            }
            info!("waiting for the Archive to start: {error}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn try_archive_connect(&self) -> Result<(AeronArchive, Aeron), AeronCError> {
        let context = AeronContext::new()?;
        context.set_dir(&self.aeron_dir.as_str().into_c_string())?;
        context.set_client_name(c"unit_test_client")?;
        let aeron = Aeron::new(&context)?;
        aeron.start()?;
        let archive = self.archive_context(&aeron)?.connect(valgrind_timeout(10))?;
        Ok((archive, aeron))
    }

    /// [`Self::start_in`] with extra `-D` JVM properties for the archiving driver.
    #[cfg(test)]
    pub(crate) fn start_with_properties(
        scratch_root: impl AsRef<Path>,
        channels: [&str; 3],
        properties: &[String],
    ) -> io::Result<Self> {
        Self::start_process([scratch_root.as_ref(); 2], channels, None, properties)
    }

    /// Start only an Archive, on this process's media driver.
    #[cfg(test)]
    pub(crate) fn start_on_existing_driver(
        &self,
        scratch_root: impl AsRef<Path>,
        channels: [&str; 3],
        archive_id: i64,
    ) -> io::Result<Self> {
        Self::start_process(
            [scratch_root.as_ref(); 2],
            channels,
            Some((&self.aeron_dir, archive_id)),
            &[],
        )
    }

    fn start_process(
        [driver_root, archive_root]: [&Path; 2],
        [
            control_request_channel,
            control_response_channel,
            recording_events_channel,
        ]: [&str; 3],
        existing_driver: Option<(&str, i64)>,
        extra_properties: &[String],
    ) -> io::Result<Self> {
        let jar = Self::aeron_all_jar()?;
        let mut own_dirs = OwnDirs(vec![Self::create_own_dir(archive_root)?]);
        own_dirs.0.push(Self::create_own_dir(driver_root)?);
        let text = |path: PathBuf| {
            path.into_os_string()
                .into_string()
                .map_err(|path| io::Error::new(io::ErrorKind::InvalidInput, format!("not UTF-8 text: {path:?}")))
        };
        let archive_dir = text(own_dirs.0[0].join("archive"))?;
        let aeron_dir = match existing_driver {
            Some((aeron_dir, _)) => aeron_dir.to_string(),
            None => text(own_dirs.0[1].join("driver"))?,
        };
        let mut args = vec![];

        args.push("--add-opens".to_string());
        args.push("java.base/jdk.internal.misc=ALL-UNNAMED".to_string());
        args.push("-cp".to_string());
        // The fat jar holds the archive classes, so it is the whole class path
        args.push(jar.to_string_lossy().into_owned());
        args.push(format!("-Daeron.dir={}", aeron_dir));
        args.push(format!("-Daeron.archive.dir={}", archive_dir));
        args.push("-Dagrona.disable.bounds.checks=true".to_string());
        args.push(format!("-Daeron.archive.control.channel={}", control_request_channel));
        args.push(format!(
            "-Daeron.archive.control.response.channel={}",
            control_response_channel
        ));
        args.push(format!(
            "-Daeron.archive.recording.events.channel={}",
            recording_events_channel
        ));
        args.push("-Daeron.archive.replication.channel=aeron:udp?endpoint=localhost:0".to_string());
        args.push("-Daeron.client.liveness.timeout=60000000000".to_string());
        args.push("-Daeron.image.liveness.timeout=60000000000".to_string());
        args.push("-Daeron.publication.unblock.timeout=65000000000".to_string());
        args.extend_from_slice(extra_properties);
        if let Some((_, archive_id)) = existing_driver {
            args.push(format!("-Daeron.archive.id={archive_id}"));
            // The first Archive also listens on the default local control stream.
            args.push("-Daeron.archive.local.control.stream.id=15402".to_string());
            args.push("io.aeron.archive.Archive".to_string());
        } else {
            args.push("io.aeron.archive.ArchivingMediaDriver".to_string());
        }

        info!("starting archive media driver [\n\tjava {}\n]", args.join(" "));

        let child = Command::new("java")
            .args(&args)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()?;
        let child = Arc::new(Mutex::new(child));
        #[cfg(test)]
        {
            let mut processes = ARCHIVE_PROCESSES.lock().unwrap_or_else(PoisonError::into_inner);
            processes.retain(|process| process.strong_count() > 0);
            processes.push(Arc::downgrade(&child));
        }

        Ok(EmbeddedArchiveMediaDriverProcess {
            child,
            #[cfg(test)]
            args,
            _own_dirs: own_dirs,
            aeron_dir,
            archive_dir,
            control_request_channel: control_request_channel.to_string(),
            control_response_channel: control_response_channel.to_string(),
            recording_events_channel: recording_events_channel.to_string(),
        })
    }

    /// Kills an Archive from [`start_on_existing_driver`](Self::start_on_existing_driver) and starts it
    /// again on the same recordings, id and channels. Returns before the new process listens.
    /// `aeron` is any client of the driver, which must outlive this Archive.
    #[cfg(test)]
    pub(crate) fn kill_and_restart(&mut self, aeron: &Aeron) -> io::Result<()> {
        {
            let mut child = self.lock_child();
            child.kill()?;
            child.wait()?;
        }

        // An Archive refuses to start while the driver still holds the counters of one with its id
        let id_flag = "-Daeron.archive.id=";
        let archive_id = self
            .args
            .iter()
            .find_map(|arg| arg.strip_prefix(id_flag)?.parse::<i64>().ok());
        let archive_id = archive_id.ok_or_else(|| io::Error::other("not an Archive on an existing driver"))?;
        let counters = aeron.counters_reader();
        crate::archive::test_support::try_wait_for("the driver to drop the killed Archive", || {
            let mut held = false;
            counters.foreach_typed_counter_fn(|_, _, counter_type, key, _| {
                held |= counter_type == crate::AeronCounterTypeId::ArchiveErrorCount
                    && key.starts_with(&archive_id.to_ne_bytes());
            });
            (!held).then_some(())
        })?;

        // The killed process's mark file looks active for 10 s, so the new process gets its own
        let mark_dir = Path::new(&self.archive_dir).join(format!("mark-{}", Aeron::nano_clock()));
        let restarted = Command::new("java")
            .arg(format!("-Daeron.archive.mark.file.dir={}", mark_dir.display()))
            .args(&self.args)
            .spawn()?;
        *self.lock_child() = restarted;
        Ok(())
    }

    fn lock_child(&self) -> MutexGuard<'_, Child> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new directory in `scratch_root`. `create_dir` fails if it exists, so it is never one that
    /// something else uses.
    fn create_own_dir(scratch_root: &Path) -> io::Result<PathBuf> {
        fs::create_dir_all(scratch_root)?;
        let mut attempt = Aeron::nano_clock();
        loop {
            let dir = scratch_root.join(format!("ergo-aeron-archive-{}-{attempt}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
                Err(e) => return Err(e),
            }
        }
    }

    /// Stops the Java processes that this test process started and still holds.
    #[cfg(test)]
    pub(crate) fn kill_all_java_processes() -> io::Result<std::process::ExitStatus> {
        let mut processes = ARCHIVE_PROCESSES.lock().expect("archive process registry poisoned");
        let mut status = std::process::ExitStatus::default();
        for process in processes.iter().filter_map(std::sync::Weak::upgrade) {
            let mut child = process.lock().expect("archive child lock poisoned");
            if let Some(exited) = child.try_wait()? {
                status = exited;
            } else {
                child.kill()?;
                status = child.wait()?;
            }
        }
        processes.retain(|process| process.strong_count() > 0);
        Ok(status)
    }
}

// Stop the child before removing its directories.
impl Drop for EmbeddedArchiveMediaDriverProcess {
    fn drop(&mut self) {
        info!("stopping the archive media driver");
        let mut child = self.lock_child();
        match child.try_wait() {
            Ok(Some(_)) => {}
            Ok(None) => {
                if let Err(e) = child.kill() {
                    error!("Failed to kill Java process: {}", e);
                }
                if let Err(e) = child.wait() {
                    error!("Failed to reap Java process: {}", e);
                }
            }
            Err(e) => error!("Failed to check Java process: {}", e),
        }
    }
}

/// The directories that this process created, removed on drop.
struct OwnDirs(Vec<PathBuf>);

impl Drop for OwnDirs {
    fn drop(&mut self) {
        for dir in &self.0 {
            if let Err(e) = fs::remove_dir_all(dir) {
                error!("cannot remove {}: {e}", dir.display());
            }
        }
    }
}

/// True if both JDK commands work. Probe once per test process.
pub fn java_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        ["java", "javac"].iter().all(|tool| {
            Command::new(tool)
                .arg("-version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
    })
}

/// Fail in CI or report a local skip when the Java Archive cannot run.
/// Use in tests returning `Result<(), Box<dyn std::error::Error>>`.
#[macro_export]
macro_rules! skip_unless_java {
    () => {
        if !$crate::testing::java_available() {
            let message =
                "install JDK 17 or later (Ubuntu: sudo apt install openjdk-17-jdk) and put java and javac on PATH";
            if std::env::var_os("CI").is_some() {
                return Err(message.into());
            }
            eprintln!("Java Archive test did not run: {message}");
            return Ok(());
        }
    };
}

/// The loop of every wait in this module: calls `look` at least once, then once a millisecond until it
/// finds something. Returns `None` once `wait` has passed.
fn look_until<T>(
    wait: Duration,
    mut look: impl FnMut() -> Result<Option<T>, AeronCError>,
) -> Result<Option<T>, AeronCError> {
    let start = Instant::now();
    loop {
        if let Some(found) = look()? {
            return Ok(Some(found));
        }
        let left = wait.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(left.min(Duration::from_millis(1)));
    }
}

fn time_until(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// For tests: blocks until `archive` records session `session_id` on stream `stream_id`, for at most
/// `timeout`. A service must not wait. It calls [`AeronArchive::poll_for_recording`] on each pass of
/// its loop, as the [`non_blocking_recording`] example does.
///
/// Call it after [`AeronArchive::start_recording`] or [`AeronArchive::extend_recording`], once the
/// publication exists. It calls [`AeronArchive::do_work`] and looks once a millisecond. Shortly before
/// the time is up, it asks the Archive why there is no recording.
///
/// ```no_run
/// # use ergo_aeron::*;
/// # use std::time::Duration;
/// # fn f(client: &Aeron, archive: &AeronArchive) -> Result<(), Box<dyn std::error::Error>> {
/// let timeout = Duration::from_secs(5);
/// archive.start_recording(c"aeron:ipc", 7, SourceLocation::Local, AutoStop::Enabled)?;
/// let publication = client.add_publication(c"aeron:ipc", 7, timeout)?;
/// let recording = testing::wait_for_recording(archive, 7, publication.session_id(), timeout)?;
/// assert_eq!(recording.check()?, RecordingState::Recording(0));
/// # Ok(()) }
/// ```
///
/// [`non_blocking_recording`]: https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron/examples/non_blocking_recording.rs
///
/// # Errors
///
/// - Time is up: [`AeronErrorType::TimedOut`]. The message says whether the Archive has no such
///   recording or has one that stopped. With a timeout of a few milliseconds there may be no time to
///   ask the Archive.
/// - The errors of [`AeronArchive::do_work`] and [`AeronArchive::poll_for_recording`].
pub fn wait_for_recording(
    archive: &AeronArchive,
    stream_id: i32,
    session_id: i32,
    timeout: Duration,
) -> Result<RecordingProgress, AeronCError> {
    wait_or_explain(
        archive,
        timeout,
        || archive.poll_for_recording(stream_id, session_id),
        |deadline| {
            let last = request_until(archive, deadline, || {
                archive.find_last_matching_recording(0, c"", stream_id, session_id)
            });
            match last {
                Ok(Some(recording_id)) => why_not_recording(archive, recording_id, deadline),
                Ok(None) => format!("the Archive has no recording of session {session_id} on stream {stream_id}"),
                Err(error) => error.to_string(),
            }
        },
    )
}

/// For tests: [`wait_for_recording`] for a recording whose ID you know. A service calls
/// [`AeronArchive::poll_for_recording_id`] on each pass of its loop.
///
/// # Errors
///
/// As for [`wait_for_recording`], but an ID always matches one recording.
pub fn wait_for_recording_id(
    archive: &AeronArchive,
    recording_id: i64,
    timeout: Duration,
) -> Result<RecordingProgress, AeronCError> {
    wait_or_explain(
        archive,
        timeout,
        || archive.poll_for_recording_id(recording_id),
        |deadline| why_not_recording(archive, recording_id, deadline),
    )
}

/// Looks until `timeout`. In its last quarter, or its last second, `why` asks the Archive for the reason.
fn wait_or_explain(
    archive: &AeronArchive,
    timeout: Duration,
    look: impl Fn() -> Result<Option<RecordingProgress>, AeronCError>,
    why: impl FnOnce(Instant) -> String,
) -> Result<RecordingProgress, AeronCError> {
    let deadline = Instant::now() + timeout;
    let look = || {
        // The Archive can accept a request and report only here that it cannot record
        archive.do_work()?;
        look()
    };
    let time_to_ask = (timeout / 4).min(Duration::from_secs(1));
    if let Some(progress) = look_until(timeout - time_to_ask, look)? {
        return Ok(progress);
    }
    let reason = if time_until(deadline).is_zero() {
        "there was no time to ask the Archive why".into()
    } else {
        why(deadline)
    };
    look_until(time_until(deadline), look)?
        .ok_or_else(|| timed_out(format!("the recording did not start within {timeout:?}: {reason}")))
}

fn why_not_recording(archive: &AeronArchive, recording_id: i64, deadline: Instant) -> String {
    match request_until(archive, deadline, || archive.get_stop_position(recording_id)) {
        Ok(Some(position)) => format!("recording {recording_id} stopped at position {position}"),
        Ok(None) => format!("recording {recording_id} is running, but its counter is not there yet"),
        Err(error) if error.code == AeronArchiveErrorCode::UnknownRecording => {
            format!("the Archive has no recording {recording_id}")
        }
        Err(error) => error.to_string(),
    }
}

/// Runs one request that gives up at `deadline`, or after the message timeout if that is sooner.
fn request_until<T>(
    archive: &AeronArchive,
    deadline: Instant,
    request: impl FnOnce() -> Result<T, AeronArchiveError>,
) -> Result<T, AeronArchiveError> {
    // C has no other limit for one request. The connection has a context of its own, and only this
    // thread uses it. The setter only stores the number
    let context = archive.get_archive_context();
    let usual = context.get_message_timeout();
    let _ = context.set_message_timeout(usual.min(time_until(deadline)));
    let result = request();
    let _ = context.set_message_timeout(usual);
    result
}

/// For tests: waits up to `wait` for [`RecordingPos::find_counter_id_by_session`] to find a counter.
/// With an Archive connection, use [`wait_for_recording`], which also checks the stream.
///
/// # Errors
///
/// A [`AeronErrorType::TimedOut`] error if there is none by then.
pub fn find_counter_id_by_session_blocking(
    counters_reader: &crate::AeronCountersReader<impl crate::ResourceStorage<crate::bindings::aeron_counters_reader_t>>,
    session_id: i32,
    archive_id: Option<i64>,
    wait: Duration,
) -> Result<i32, AeronCError> {
    look_until(wait, || {
        Ok(RecordingPos::find_counter_id_by_session(
            counters_reader,
            session_id,
            archive_id,
        ))
    })?
    .ok_or_else(|| {
        timed_out(format!(
            "no recording position counter for session {session_id} within {wait:?}"
        ))
    })
}

/// For tests: waits up to `wait` for [`RecordingPos::get_recording_id`] to read the recording ID of
/// `counter_id`.
///
/// # Errors
///
/// A [`AeronErrorType::TimedOut`] error if it is not an allocated recording position counter by
/// then.
pub fn get_recording_id_blocking(
    counters_reader: &crate::AeronCountersReader<impl crate::ResourceStorage<crate::bindings::aeron_counters_reader_t>>,
    counter_id: i32,
    wait: Duration,
) -> Result<i64, AeronCError> {
    let mut last_error = None;
    let found = look_until(wait, || {
        Ok(RecordingPos::get_recording_id(counters_reader, counter_id)
            .map_err(|error| last_error = Some(error))
            .ok())
    })?;
    found.ok_or_else(|| {
        let error = last_error.map(|error| error.to_string()).unwrap_or_default();
        timed_out(format!("counter {counter_id} after {wait:?}: {error}"))
    })
}

fn timed_out(message: String) -> AeronCError {
    AeronCError::with_message(AeronErrorType::TimedOut.code(), message)
}

/// How [`RecordingProgressExt::wait_until`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingWait {
    /// The recording reached the target; the position read is carried.
    Reached(i64),
    /// The recording stopped before a check saw the target. It may have reached it between two
    /// checks: compare [`AeronArchive::get_stop_position`] with the target.
    Stopped,
    /// Another recording reused the counter, so this one stopped. Handle it like [`Self::Stopped`].
    CounterReplaced,
    /// The deadline passed with the recording still short of the target; the last position read
    /// is carried.
    TimedOut(i64),
}

/// Blocking waits on a recording, for tests. A service calls [`AeronArchive::poll_for_recording`] and
/// then [`RecordingProgress::check`] on each pass of its loop.
///
/// The two `resolve` calls need no Archive connection. With one, use [`wait_for_recording`]: it checks
/// the stream too, and says why there is no recording.
///
/// Each method sleeps a millisecond between checks and runs an agent-invoker client's conductor.
pub trait RecordingProgressExt: Sized {
    /// Waits until `deadline` for [`RecordingPos::find_counter_id_by_session`] to find the position
    /// counter of `session_id`, in one Archive or, with `None`, in any.
    ///
    /// # Errors
    ///
    /// An [`AeronErrorType::TimedOut`] error if there was no such counter before `deadline`, or the
    /// error of the client's conductor.
    fn resolve(aeron: &Aeron, archive_id: Option<i64>, session_id: i32, deadline: Instant)
    -> Result<Self, AeronCError>;

    /// Like [`Self::resolve`], by recording id.
    ///
    /// # Errors
    ///
    /// As for [`Self::resolve`].
    fn resolve_recording(
        aeron: &Aeron,
        archive_id: Option<i64>,
        recording_id: i64,
        deadline: Instant,
    ) -> Result<Self, AeronCError>;

    /// Waits until the recording reaches `position`, stops, or `deadline` passes.
    ///
    /// # Errors
    ///
    /// Aeron could not read the counter, or the client's conductor failed.
    fn wait_until(&self, position: i64, deadline: Instant) -> Result<RecordingWait, AeronCError>;
}

impl RecordingProgressExt for RecordingProgress {
    fn resolve(
        aeron: &Aeron,
        archive_id: Option<i64>,
        session_id: i32,
        deadline: Instant,
    ) -> Result<Self, AeronCError> {
        resolve_progress(aeron, deadline, format_args!("session {session_id}"), || {
            RecordingPos::find_counter_id_by_session(&aeron.counters_reader(), session_id, archive_id)
        })
    }

    fn resolve_recording(
        aeron: &Aeron,
        archive_id: Option<i64>,
        recording_id: i64,
        deadline: Instant,
    ) -> Result<Self, AeronCError> {
        resolve_progress(aeron, deadline, format_args!("recording {recording_id}"), || {
            RecordingPos::find_counter_id_by_recording_id(&aeron.counters_reader(), recording_id, archive_id)
        })
    }

    fn wait_until(&self, position: i64, deadline: Instant) -> Result<RecordingWait, AeronCError> {
        let mut last_seen = 0;
        let ended = look_until(time_until(deadline), || {
            drive(&self.aeron)?;
            Ok(match self.check()? {
                RecordingState::Recording(seen) if seen >= position => Some(RecordingWait::Reached(seen)),
                RecordingState::Recording(seen) => {
                    last_seen = seen;
                    None
                }
                RecordingState::Stopped => Some(RecordingWait::Stopped),
                RecordingState::CounterReplaced => Some(RecordingWait::CounterReplaced),
            })
        })?;
        Ok(ended.unwrap_or(RecordingWait::TimedOut(last_seen)))
    }
}

fn resolve_progress(
    aeron: &Aeron,
    deadline: Instant,
    wanted: std::fmt::Arguments,
    find: impl Fn() -> Option<i32>,
) -> Result<RecordingProgress, AeronCError> {
    look_until(time_until(deadline), || {
        drive(aeron)?;
        Ok(find().and_then(|counter_id| RecordingProgress::new(aeron, counter_id).ok()))
    })?
    .ok_or_else(|| {
        timed_out(format!(
            "no recording position counter for {wanted} before the deadline"
        ))
    })
}

/// Runs an agent-invoker client's conductor, so a long wait keeps the client alive.
fn drive(aeron: &Aeron) -> Result<(), AeronCError> {
    if aeron.context().get_use_conductor_agent_invoker() {
        aeron.main_do_work()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The process owns only the directories it made: whatever else is in the two roots stays.
    #[test]
    fn a_process_removes_only_its_own_directory() -> io::Result<()> {
        if !java_available() {
            return Ok(());
        }
        let root = std::env::temp_dir().join(format!("ergo-aeron-scratch-{}", std::process::id()));
        fs::create_dir(&root)?;
        fs::write(root.join("mine"), "keep")?;
        let disk = root.join("disk");
        let start = || {
            EmbeddedArchiveMediaDriverProcess::start_in(
                &root,
                &disk,
                "aeron:udp?endpoint=localhost:0",
                "aeron:udp?endpoint=localhost:0",
                "aeron:udp?endpoint=localhost:0",
            )
        };
        let (first, second) = (start()?, start()?);
        assert_ne!(first.aeron_dir(), second.aeron_dir());
        assert!(Path::new(first.archive_dir()).starts_with(&disk));
        assert!(!Path::new(first.aeron_dir()).starts_with(&disk));
        drop((first, second));
        let left = (fs::read_dir(&root)?.count(), fs::read_dir(&disk)?.count());
        fs::remove_dir_all(&root)?;
        // Only `mine` and `disk` itself
        assert_eq!(left, (2, 0), "a stopped process left a directory");
        Ok(())
    }

    /// A SNAPSHOT version names many Aeron revisions, so a marker from another revision is stale.
    #[test]
    fn a_marker_from_another_revision_is_not_ready() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("ergo-aeron-jar-marker-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let (jar, ready) = (dir.join("aeron-all.jar"), dir.join("ready"));
        fs::write(&jar, "")?;
        fs::write(&ready, "old-revision")?;
        let stale = EmbeddedArchiveMediaDriverProcess::jar_is_ready(&ready, &jar, Some(b"new-revision"));
        let current = EmbeddedArchiveMediaDriverProcess::jar_is_ready(&ready, &jar, Some(b"old-revision"));
        fs::remove_dir_all(&dir)?;
        assert!(!stale, "a marker written for another revision vouched for the jar");
        assert!(current, "the marker for this revision was not accepted");
        Ok(())
    }

    /// A detached `HEAD` (directly or through a submodule's `gitdir:` link) is the key, a tree
    /// without `.git` has the empty key, and anything else has none, so its jar is never ready.
    #[test]
    fn only_a_detached_head_or_an_export_keys_the_marker() -> io::Result<()> {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let root = std::env::temp_dir().join(format!("ergo-aeron-marker-revision-{}", std::process::id()));
        let tree = |name: &str| root.join(name);
        fs::create_dir(&root)?;
        let result = (|| -> io::Result<()> {
            let key = |name: &str| EmbeddedArchiveMediaDriverProcess::marker_revision(&tree(name));
            fs::create_dir_all(tree("detached").join(".git"))?;
            fs::write(tree("detached").join(".git/HEAD"), format!("{commit}\n"))?;
            assert_eq!(key("detached"), Some(commit.as_bytes().to_vec()));

            fs::create_dir(tree("submodule"))?;
            fs::write(tree("submodule").join(".git"), "gitdir: ../detached/.git\n")?;
            assert_eq!(key("submodule"), Some(commit.as_bytes().to_vec()));

            fs::create_dir_all(tree("branch").join(".git"))?;
            fs::write(tree("branch").join(".git/HEAD"), "ref: refs/heads/main\n")?;
            assert_eq!(key("branch"), None);

            fs::create_dir(tree("unmounted"))?;
            fs::write(tree("unmounted").join(".git"), "gitdir: ../missing/.git\n")?;
            assert_eq!(key("unmounted"), None);

            assert_eq!(key("exported"), Some(Vec::new()));

            // A branch checkout must not match the empty marker earlier builds wrote
            let (jar, ready) = (root.join("aeron-all.jar"), root.join("ready"));
            fs::write(&jar, "")?;
            fs::write(&ready, "")?;
            assert!(!EmbeddedArchiveMediaDriverProcess::jar_is_ready(
                &ready,
                &jar,
                key("branch").as_deref()
            ));
            Ok(())
        })();
        fs::remove_dir_all(&root)?;
        result
    }
}
