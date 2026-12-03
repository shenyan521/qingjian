#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod library;
mod metadata;
mod nlp;
mod semantic;
mod server;
mod system_open;

use parking_lot::Mutex;
use std::sync::Arc;
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

struct ReaderSession {
    profile: PathBuf,
    runtime: Mutex<Option<(String, Arc<library::AppLibrary>)>>,
    pending: Mutex<Vec<PathBuf>>,
}

fn session_token() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1)
    )
}

#[tauri::command]
fn start_reader_mode(state: tauri::State<ReaderSession>) -> Result<String, String> {
    let mut runtime = state.runtime.lock();
    if let Some((api, _)) = runtime.as_ref() {
        return Ok(api.clone());
    }
    let lib = library::AppLibrary::start_reader(state.profile.clone());
    let api = server::start(Arc::clone(&lib), session_token())?;
    *runtime = Some((api.clone(), lib));
    Ok(api)
}

#[tauri::command]
fn take_reader_files(state: tauri::State<ReaderSession>) -> Vec<PathBuf> {
    std::mem::take(&mut *state.pending.lock())
}

#[tauri::command]
fn open_reader_file(
    state: tauri::State<ReaderSession>,
    path: PathBuf,
) -> Result<serde_json::Value, String> {
    let lib = state
        .runtime
        .lock()
        .as_ref()
        .map(|(_, lib)| Arc::clone(lib))
        .ok_or("阅读模式尚未启动")?;
    lib.open_reader_file(&path)
}

#[tauri::command]
async fn start_library_mode(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    let (api, profile) = tauri::async_runtime::spawn_blocking(boot_local_engine)
        .await
        .map_err(|e| e.to_string())??;
    let init = format!(
        "window.__QINGJIAN__={};",
        serde_json::json!({"api":api,"mode":"library","error":""})
    );
    WebviewWindowBuilder::new(&app, "library", WebviewUrl::App("index.html".into()))
        .title(env::var("TSF_WINDOW_TITLE").unwrap_or_else(|_| "青简".into()))
        .inner_size(1280.0, 860.0)
        .min_inner_size(900.0, 600.0)
        .data_directory(profile.join("窗口数据"))
        .initialization_script(&init)
        .build()
        .map_err(|e| e.to_string())?;
    window.destroy().map_err(|e| e.to_string())
}

fn config_dir() -> PathBuf {
    if let Some(p) = env::var_os("TSF_CONFIG_DIR") {
        return PathBuf::from(p);
    }
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_else(|| env::temp_dir().into_os_string()))
        .join("青简")
}

fn config_file() -> PathBuf {
    config_dir().join("应用配置.json")
}

fn choose_library_root() -> Result<(PathBuf, PathBuf), String> {
    let cfg_path = config_file();
    if let Some(parent) = cfg_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录: {e}"))?;
    }

    let mut saved: serde_json::Value = fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));

    let exe_path = env::current_exe().map_err(|e| e.to_string())?;
    let exe_dir = exe_path
        .parent()
        .ok_or_else(|| "无法获取可执行文件目录".to_string())?
        .to_path_buf();
    let exe_stem = exe_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let exe_key = exe_dir.to_string_lossy().to_string();

    // 便携版优先识别：可执行文件所在目录存在「青简数据」或「_青简」，或含书库子目录结构
    let is_portable = exe_dir.join("青简数据").is_dir()
        || exe_dir.join("_青简").is_dir()
        || (!exe_stem.contains("独立") && dir_has_portable_library(&exe_dir));

    let root = if let Some(env_root) = env::var_os("TSF_LIBRARY_ROOT") {
        PathBuf::from(env_root)
    } else if is_portable {
        if let Some(custom) = saved["portable_overrides"][&exe_key]
            .as_str()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
        {
            custom
        } else {
            exe_dir.clone()
        }
    } else if let Some(saved_root) = saved["root"]
        .as_str()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
    {
        saved_root
    } else {
        rfd::FileDialog::new()
            .set_title("选择书库文件夹")
            .pick_folder()
            .ok_or_else(|| "尚未选择书库目录".to_string())?
    };

    let profile = env::var_os("TSF_PROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("青简数据"));
    fs::create_dir_all(&profile).map_err(|e| format!("无法创建数据目录: {e}"))?;

    // 仅独立版将所选目录写入全局配置，避免便携版启动时覆盖或读取独立版目录
    if !is_portable && env::var_os("TSF_LIBRARY_ROOT").is_none() {
        saved["root"] = serde_json::json!(root.to_string_lossy());
        saved["profile"] = serde_json::json!(profile.to_string_lossy());
        let _ = fs::write(
            &cfg_path,
            serde_json::to_vec_pretty(&saved).unwrap_or_default(),
        );
    }

    Ok((root, profile))
}

fn dir_has_portable_library(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut direct_books = 0usize;
    let mut nested_book_dirs = 0usize;
    for entry in entries.flatten().take(48) {
        let path = entry.path();
        if path.is_file() {
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(novel_search::is_supported_book_extension)
            {
                direct_books += 1;
                if direct_books >= 5 {
                    return true;
                }
            }
        } else if path.is_dir() {
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if matches!(
                name_s.as_ref(),
                "_青简"
                    | "青简数据"
                    | "desktop"
                    | "novel-search"
                    | "target"
                    | "node_modules"
                    | ".git"
            ) || name_s.starts_with('.')
            {
                continue;
            }
            if dir_contains_books_shallow(&path, 2) {
                nested_book_dirs += 1;
                if nested_book_dirs >= 2 {
                    return true;
                }
            }
        }
    }
    false
}

fn dir_contains_books_shallow(dir: &Path, depth: u8) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten().take(30) {
        let path = entry.path();
        if path.is_file() {
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(novel_search::is_supported_book_extension)
            {
                return true;
            }
        } else if depth > 0 && path.is_dir() && dir_contains_books_shallow(&path, depth - 1) {
            return true;
        }
    }
    false
}

#[tauri::command]
fn set_reader_fullscreen(window: tauri::Window, fullscreen: bool) -> Result<(), String> {
    window.set_fullscreen(fullscreen).map_err(|e| e.to_string())
}

#[tauri::command]
fn finish_close(window: tauri::Window) -> Result<(), String> {
    window.destroy().map_err(|e| e.to_string())
}

#[tauri::command]
async fn change_library(app: tauri::AppHandle) -> Result<(), String> {
    let selected = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("选择书库文件夹")
            .pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;

    if let Some(root) = selected {
        let cfg_path = config_file();
        if let Some(parent) = cfg_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut config: serde_json::Value = fs::read_to_string(&cfg_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        if let Ok(exe_path) = env::current_exe()
            && let Some(exe_dir) = exe_path.parent()
            && (exe_dir.join("青简数据").is_dir()
                || exe_dir.join("_青简").is_dir()
                || dir_has_portable_library(exe_dir))
        {
            if !config["portable_overrides"].is_object() {
                config["portable_overrides"] = serde_json::json!({});
            }
            let exe_key = exe_dir.to_string_lossy().to_string();
            config["portable_overrides"][&exe_key] = serde_json::json!(root.to_string_lossy());
        } else {
            config["root"] = serde_json::json!(root.to_string_lossy());
        }
        fs::write(
            &cfg_path,
            serde_json::to_vec_pretty(&config).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        app.restart();
    }
    Ok(())
}

fn boot_local_engine() -> Result<(String, PathBuf), String> {
    let (root, profile) = choose_library_root()?;
    let token = session_token();
    let lib = library::AppLibrary::start(root, profile.clone());
    let api = server::start(lib, token)?;
    Ok((api, profile))
}

fn main() {
    let scratch = tempfile::Builder::new()
        .prefix("qingjian-reader-")
        .tempdir()
        .expect("无法创建临时阅读目录");
    let files: Vec<PathBuf> = env::args_os().skip(1).map(PathBuf::from).collect();
    let mode = if files.is_empty() { "choose" } else { "reader" };
    let scratch_path = scratch.path().to_path_buf();
    let app = tauri::Builder::default()
        .manage(ReaderSession {profile:scratch.path().to_path_buf(),runtime:Mutex::new(None),pending:Mutex::new(files)})
        .invoke_handler(tauri::generate_handler![
            change_library,
            set_reader_fullscreen,
            finish_close,
            start_reader_mode,
            start_library_mode,
            take_reader_files,
            open_reader_file
        ])
        .on_window_event(|window, event| {
            if window.label() == "main" && let tauri::WindowEvent::DragDrop(event) = event {
                if let tauri::DragDropEvent::Drop { paths, .. } = event {
                    *window.state::<ReaderSession>().pending.lock() = paths.clone();
                }
                let status = match event {
                    tauri::DragDropEvent::Enter { .. } | tauri::DragDropEvent::Over { .. } => "enter",
                    tauri::DragDropEvent::Drop { .. } => "drop",
                    _ => "leave",
                };
                if let Some(webview) = window.app_handle().get_webview_window(window.label()) {
                    let _ = webview.eval(format!("window.dispatchEvent(new CustomEvent('qingjian-file-drag',{{detail:'{status}'}}));"));
                }
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && let Some(webview) = window.app_handle().get_webview_window(window.label())
                && webview.eval("if(window.__QINGJIAN_CLOSE_READY__){window.dispatchEvent(new Event('qingjian-close-request'));}else{window.__TAURI_INTERNALS__.invoke('finish_close');}").is_ok() {
                    api.prevent_close();
            }
        })
        .setup(move |app| {
            let init = format!(
                "window.__QINGJIAN__={};",
                serde_json::json!({ "api": "", "error": "", "mode": mode })
            );
            let window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title(env::var("TSF_WINDOW_TITLE").unwrap_or_else(|_| "青简".into()))
                    .inner_size(1280.0, 860.0)
                    .min_inner_size(900.0, 600.0)
                    .initialization_script(&init)
                    .data_directory(app.state::<ReaderSession>().profile.join("窗口数据"))
                    .incognito(true);
            window.build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("无法创建青简窗口");
    // App::run exits the process directly, skipping TempDir's destructor. Return
    // from the event loop first so WebView releases its profile before cleanup.
    let exit_code = app.run_return(|_, _| {});
    drop(scratch);
    for _ in 0..40 {
        if !scratch_path.exists() || fs::remove_dir_all(&scratch_path).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::process::exit(exit_code);
}
