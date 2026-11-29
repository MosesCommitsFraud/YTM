//! Downloads through yt-dlp, like the old app's "downloader" mod.
//!
//! The app does not fetch YouTube's streams itself: it hands the song's address to the
//! yt-dlp tool (which has to be installed, e.g. `winget install yt-dlp`) and follows its
//! progress. Songs are saved as MP3 with title, artist, album and cover embedded.

use std::{
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
};

use crate::api::Track;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Waiting,
    /// 0..1
    Running(f32),
    Done(PathBuf),
    Failed(String),
}

pub struct Job {
    pub track: Track,
    pub status: Mutex<Status>,
}

impl Job {
    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or(Status::Failed("internal error".into()))
    }

    fn set(&self, status: Status) {
        if let Ok(mut current) = self.status.lock() {
            *current = status;
        }
    }
}

/// Runs one download at a time on a worker thread.
pub struct Downloader {
    tx: mpsc::Sender<(Arc<Job>, PathBuf)>,
    pub jobs: Vec<Arc<Job>>,
}

impl Downloader {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<(Arc<Job>, PathBuf)>();
        std::thread::Builder::new()
            .name("downloads".into())
            .spawn(move || {
                for (job, dir) in rx {
                    run(&job, &dir);
                }
            })
            .expect("could not start the download thread");
        Self { tx, jobs: Vec::new() }
    }

    /// Queues a song; returns `false` when it is already queued or running.
    pub fn add(&mut self, track: Track, dir: PathBuf) -> bool {
        let busy = self.jobs.iter().any(|job| {
            job.track.video_id == track.video_id && matches!(job.status(), Status::Waiting | Status::Running(_))
        });
        if busy {
            return false;
        }
        let job = Arc::new(Job {
            track,
            status: Mutex::new(Status::Waiting),
        });
        self.jobs.push(job.clone());
        let _ = self.tx.send((job, dir));
        true
    }

    pub fn active(&self) -> usize {
        self.jobs
            .iter()
            .filter(|job| matches!(job.status(), Status::Waiting | Status::Running(_)))
            .count()
    }

    /// Forgets finished and failed downloads.
    pub fn clear_finished(&mut self) {
        self.jobs.retain(|job| matches!(job.status(), Status::Waiting | Status::Running(_)));
    }
}

/// The Music folder, or the home folder when there is none.
pub fn default_dir() -> PathBuf {
    dirs::audio_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("YTM")
}

/// yt-dlp on the PATH.
pub fn find_ytdlp() -> Option<PathBuf> {
    let name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).map(|dir| dir.join(name)).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .find(|candidate| candidate.is_file())
}

fn run(job: &Job, dir: &Path) {
    let Some(ytdlp) = find_ytdlp() else {
        job.set(Status::Failed(crate::i18n::t("yt-dlp ist nicht installiert (winget install yt-dlp)").into()));
        return;
    };
    if let Err(err) = std::fs::create_dir_all(dir) {
        job.set(Status::Failed(format!("Ordner {}: {err}", dir.display())));
        return;
    }
    job.set(Status::Running(0.));
    let url = format!("https://music.youtube.com/watch?v={}", job.track.video_id);
    let template = dir.join("%(artist,uploader)s - %(track,title)s.%(ext)s");
    let mut command = Command::new(ytdlp);
    command
        .args(["--newline", "--progress", "--no-playlist", "--no-warnings"])
        .args(["-f", "bestaudio", "-x", "--audio-format", "mp3", "--audio-quality", "0"])
        .args(["--embed-metadata", "--embed-thumbnail", "--convert-thumbnails", "jpg"])
        .args(["--print", "after_move:filepath", "-o"])
        .arg(&template)
        .arg(&url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // No console window flashing up for the tool.
        command.creation_flags(0x0800_0000);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            job.set(Status::Failed(format!("yt-dlp startet nicht: {err}")));
            return;
        }
    };
    let stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut last = String::new();
        if let Some(stderr) = stderr {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    last = line;
                }
            }
        }
        last
    });

    let mut saved = None;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(percent) = progress(&line) {
                job.set(Status::Running(percent));
            } else if !line.starts_with('[') && !line.trim().is_empty() {
                saved = Some(PathBuf::from(line.trim()));
            }
        }
    }
    let ok = child.wait().map(|status| status.success()).unwrap_or(false);
    let last_error = errors.join().unwrap_or_default();
    match (ok, saved) {
        (true, Some(path)) => {
            log::info!("downloaded {}", path.display());
            job.set(Status::Done(path));
        }
        (true, None) => job.set(Status::Done(dir.to_path_buf())),
        (false, _) => {
            let message = last_error.trim_start_matches("ERROR: ").to_string();
            log::warn!("download failed: {message}");
            job.set(Status::Failed(if message.is_empty() { crate::i18n::t("yt-dlp ist fehlgeschlagen").into() } else { message }));
        }
    }
}

/// "[download]  42.3% of 3.51MiB at 1.2MiB/s ETA 00:02" -> 0.423
fn progress(line: &str) -> Option<f32> {
    let rest = line.strip_prefix("[download]")?.trim_start();
    let percent = rest.split('%').next()?.trim();
    percent.parse::<f32>().ok().map(|p| (p / 100.).clamp(0., 1.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines() {
        assert_eq!(progress("[download]  42.5% of 3.51MiB at 1.2MiB/s ETA 00:02"), Some(0.425));
        assert_eq!(progress("[download] 100% of 3.51MiB in 00:03"), Some(1.0));
        assert_eq!(progress("[download] Destination: x.webm"), None);
        assert_eq!(progress("[ExtractAudio] Destination: x.mp3"), None);
    }
}
