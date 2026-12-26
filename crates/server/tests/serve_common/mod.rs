//! Runs the real `mcp-forge serve`.
#![allow(dead_code)]

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::{Child, Command};

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub fn program(data: &Path, port: u16, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mcp-forge"));
    c.args([
        "serve",
        "--bind",
        &format!("127.0.0.1:{port}"),
        "--data-dir",
    ])
    .arg(data)
    .args(args)
    .env("RUST_LOG", "info")
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    c
}

pub async fn listens(port: u16) {
    for _ in 0..400 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("nothing listens on {port}");
}

/// `serve --restart-on-crash`; dropping it ends the parent and its server.
pub struct Watched {
    pub parent: Child,
    pub dir: tempfile::TempDir,
    port: u16,
}

impl Watched {
    pub async fn start(port: u16, args: &[&str]) -> Self {
        Self::start_in(tempfile::tempdir().unwrap(), port, args).await
    }

    pub async fn start_in(dir: tempfile::TempDir, port: u16, args: &[&str]) -> Self {
        let parent = program(dir.path(), port, args)
            .arg("--restart-on-crash")
            .spawn()
            .unwrap();
        Self { parent, dir, port }
    }

    pub async fn listens(&self) {
        listens(self.port).await;
    }

    /// Everything in the log files.
    pub fn log(&self) -> String {
        let Ok(files) = std::fs::read_dir(self.dir.path().join("logs")) else {
            return String::new();
        };
        files
            .map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap())
            .collect()
    }

    fn servers(&self) -> Vec<u32> {
        self.log()
            .lines()
            .filter_map(|l| {
                l.split_once("watching the server pid=")?
                    .1
                    .trim()
                    .parse()
                    .ok()
            })
            .collect()
    }

    /// The process id of the `n`th server the parent started.
    pub async fn server(&self, n: usize) -> u32 {
        for _ in 0..400 {
            if let Some(pid) = self.servers().get(n - 1) {
                return *pid;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no server {n} in {}", self.log());
    }

    pub fn kill(&self, pid: u32) {
        let pid = pid.to_string();
        let mut c = if cfg!(windows) {
            let mut c = std::process::Command::new("taskkill");
            c.args(["/F", "/PID", &pid]);
            c
        } else {
            let mut c = std::process::Command::new("kill");
            c.args(["-9", &pid]);
            c
        };
        let _ = c.stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        // The parent first, so it doesn't start another.
        let _ = self.parent.start_kill();
        let running = matches!(self.parent.try_wait(), Ok(None));
        if let (true, Some(pid)) = (running, self.servers().last()) {
            self.kill(*pid);
        }
    }
}
