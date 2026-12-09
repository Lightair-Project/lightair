//! Voice isolation's models: downloaded on request into the data folder (pinned, SHA-256
//! checked), removed on request. Settings › Audio › Voice isolation shows and drives them.

use std::sync::Mutex;

use lightair_audio::isolate::files::{self, ModelFile};

/// The two models, in the order Settings lists them.
pub const MODELS: [&ModelFile; 2] = [&files::REALTIME, &files::OFFLINE];

#[derive(Clone, Default)]
pub enum State {
    #[default]
    Idle,
    /// Downloading: the share received so far.
    Downloading(f32),
    Failed(String),
}

static STATE: Mutex<[State; 2]> = Mutex::new([State::Idle, State::Idle]);

/// Tells the isolator where the models live; once, at startup.
pub fn init() {
    lightair_audio::isolate::shared::set_data_dir(lightair_platform::paths::data_dir());
}

/// Whether this computer can run the models (a Mac's GPU).
pub fn supported() -> bool {
    cfg!(target_os = "macos")
}

/// Whether model `i` is downloaded (kept: drawn often; looked at again after a download or a
/// removal, and every 10 seconds).
pub fn present(i: usize) -> bool {
    PRESENT.get(&i)
}

static PRESENT: crate::slow::SlowMap<usize, bool> =
    crate::slow::SlowMap::new(std::time::Duration::from_secs(10), |i| MODELS[*i].present(&lightair_platform::paths::data_dir()));

pub fn state(i: usize) -> State {
    STATE.lock().unwrap()[i].clone()
}

fn set(i: usize, s: State) {
    PRESENT.forget();
    STATE.lock().unwrap()[i] = s;
}

/// Starts downloading model `i` on a thread (nothing if it's already downloading).
pub fn download(i: usize) {
    if matches!(state(i), State::Downloading(_)) {
        return;
    }
    set(i, State::Downloading(0.0));
    std::thread::spawn(move || {
        let m = MODELS[i];
        let path = m.path(&lightair_platform::paths::data_dir());
        let r = fetch(i, m, &path);
        set(i, r.err().map_or(State::Idle, State::Failed));
    });
}

fn fetch(i: usize, m: &ModelFile, path: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(path.parent().ok_or("no folder")?).map_err(|e| e.to_string())?;
    let part = path.with_extension("part");
    let mut child = std::process::Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&part)
        .arg(m.url)
        .spawn()
        .map_err(|e| e.to_string())?;
    let ok = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status.success();
        }
        let got = std::fs::metadata(&part).map_or(0, |md| md.len());
        set(i, State::Downloading(got as f32 / m.bytes as f32));
        std::thread::sleep(std::time::Duration::from_millis(250));
    };
    if !ok {
        let _ = std::fs::remove_file(&part);
        return Err("couldn't reach the download".into());
    }
    if sha256(&part)? != m.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err("the download was damaged; try again".into());
    }
    std::fs::rename(&part, path).map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn sha256(path: &std::path::Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(not(target_os = "macos"))]
fn sha256(_path: &std::path::Path) -> Result<String, String> {
    Err("voice isolation needs a Mac".into())
}

/// Deletes model `i` (a track using it falls back to the dry sound until it's back).
pub fn remove(i: usize) {
    let _ = std::fs::remove_file(MODELS[i].path(&lightair_platform::paths::data_dir()));
    PRESENT.forget();
    set(i, State::Idle);
}
