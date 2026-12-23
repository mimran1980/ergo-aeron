//! The media driver and the Archive, each in a Java process of its own. This plays systemd or
//! Kubernetes: it starts them again when they end.

use ergo_aeron::testing::EmbeddedArchiveMediaDriverProcess;
use std::error::Error;
use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Server {
    Driver,
    Archive,
}

pub struct Servers {
    pub root: PathBuf,
    pub archive_channel: String,
    /// More `-D` settings for both.
    pub settings: Vec<String>,
    /// The driver, then the Archive.
    pub running: [Option<Child>; 2],
    try_at: [Option<Instant>; 2],
}

impl Servers {
    /// Prepares the servers in a new folder. [`Self::keep_running`] starts them.
    pub fn new(root: PathBuf, port: u16) -> Result<Self, Box<dyn Error>> {
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            archive_channel: format!("aeron:udp?endpoint=localhost:{port}"),
            settings: Vec::new(),
            running: [None, None],
            try_at: [None, None],
        })
    }

    pub fn aeron_dir(&self) -> String {
        format!("{}/shm", self.root.display())
    }

    /// Starts each of `servers` that does not run. After a crash, a new one refuses to start for about
    /// 10 seconds by default, because the old one could still be alive. So this keeps trying.
    pub fn keep_running(&mut self, servers: &[Server]) -> Result<(), Box<dyn Error>> {
        for &server in servers {
            let index = server as usize;
            if let Some(child) = &mut self.running[index] {
                if child.try_wait()?.is_none() {
                    continue;
                }
                self.running[index] = None;
                self.try_at[index] = Some(Instant::now() + Duration::from_millis(200));
            }
            if self.try_at[index].is_none_or(|try_at| Instant::now() > try_at) {
                self.running[index] = Some(self.start(server)?);
            }
        }
        Ok(())
    }

    fn start(&self, server: Server) -> Result<Child, Box<dyn Error>> {
        let class = match server {
            Server::Driver => "io.aeron.driver.MediaDriver",
            Server::Archive => "io.aeron.archive.Archive",
        };
        let errors = File::options()
            .create(true)
            .append(true)
            .open(self.root.join("java-errors.log"))?;
        let child = Command::new("java")
            .args(["--add-opens", "java.base/jdk.internal.misc=ALL-UNNAMED", "-cp"])
            .arg(EmbeddedArchiveMediaDriverProcess::aeron_all_jar()?)
            .arg(format!("-Daeron.dir={}", self.aeron_dir()))
            .arg(format!("-Daeron.archive.dir={}/archive", self.root.display()))
            .arg(format!("-Daeron.archive.control.channel={}", self.archive_channel))
            .arg("-Daeron.archive.replication.channel=aeron:udp?endpoint=localhost:0")
            .arg("-Daeron.archive.recording.events.enabled=false")
            .args(&self.settings)
            .arg(class)
            .stdout(Stdio::null())
            .stderr(errors)
            .spawn()?;
        Ok(child)
    }

    /// Kills a server, as `kill -9` or the out-of-memory killer does.
    pub fn kill(&mut self, server: Server) -> Result<(), Box<dyn Error>> {
        if let Some(mut child) = self.running[server as usize].take() {
            child.kill()?;
            child.wait()?; // blocks: for a moment, because the process was just killed
        }
        Ok(())
    }
}

impl Drop for Servers {
    fn drop(&mut self) {
        for server in [Server::Archive, Server::Driver] {
            let _ = self.kill(server);
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}
