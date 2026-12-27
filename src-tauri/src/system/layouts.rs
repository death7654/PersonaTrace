// layouts.rs
//
// Remembers where a workspace's windows were and puts them back after it is launched.

use crate::storage::database::{AppDatabase, PATH};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::State;
use uuid::Uuid;

type Db = Arc<Mutex<AppDatabase>>;
/// Workspace id to (program name, show state, left/top/right/bottom).
type Layouts = HashMap<String, Vec<(String, u32, [i32; 4])>>;

#[repr(C)]
#[derive(Default)]
struct Placement {
    length: u32,
    flags: u32,
    show: u32,
    min: [i32; 2],
    max: [i32; 2],
    normal: [i32; 4],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, data: isize) -> i32;
    fn IsWindowVisible(window: isize) -> i32;
    fn GetWindowTextLengthW(window: isize) -> i32;
    fn GetWindowThreadProcessId(window: isize, process_id: *mut u32) -> u32;
    fn GetWindowPlacement(window: isize, placement: *mut Placement) -> i32;
    fn SetWindowPlacement(window: isize, placement: *const Placement) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> isize;
    fn QueryFullProcessImageNameW(process: isize, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

unsafe extern "system" fn collect(window: isize, data: isize) -> i32 {
    unsafe {
        if IsWindowVisible(window) != 0 && GetWindowTextLengthW(window) > 0 {
            (*(data as *mut Vec<isize>)).push(window);
        }
    }
    1
}

/// Each program's front-most window, by lower-case file name.
fn windows_by_program() -> HashMap<String, isize> {
    let mut windows: Vec<isize> = Vec::new();
    unsafe { EnumWindows(collect, &mut windows as *mut _ as isize) };
    let mut out = HashMap::new();
    for window in windows {
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            let process = OpenProcess(0x1000, 0, pid); // limited query access
            let ok = process != 0 && QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size) != 0;
            if process != 0 {
                CloseHandle(process);
            }
            ok
        };
        if ok {
            let path = String::from_utf16_lossy(&buffer[..size as usize]);
            if let Some(name) = path.rsplit('\\').next() {
                out.entry(name.to_ascii_lowercase()).or_insert(window);
            }
        }
    }
    out
}

fn read() -> Layouts {
    std::fs::read_to_string(PATH.join("layouts.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Saves where the workspace's open apps are now. Returns how many were saved.
#[tauri::command]
pub fn save_layout(db: State<'_, Db>, workspace_id: String, app_ids: Vec<Uuid>) -> Result<usize, String> {
    let programs: Vec<String> = {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        app_ids.iter().filter_map(|id| d.apps.get(id)).map(|a| a.executable_name.to_ascii_lowercase()).collect()
    };
    let windows = windows_by_program();
    let mut saved = Vec::new();
    for program in programs {
        let Some(&window) = windows.get(&program) else { continue };
        let mut p = Placement { length: std::mem::size_of::<Placement>() as u32, ..Default::default() };
        if unsafe { GetWindowPlacement(window, &mut p) } == 0 {
            continue;
        }
        // a minimised window is saved as it will look when restored
        let show = if p.show == 3 || (p.show == 2 && p.flags & 2 != 0) { 3 } else { 1 };
        saved.push((program, show, p.normal));
    }
    if saved.is_empty() {
        return Err("Open the workspace's apps and arrange them first".to_string());
    }
    let count = saved.len();
    let mut all = read();
    all.insert(workspace_id, saved);
    let json = serde_json::to_string(&all).map_err(|e| e.to_string())?;
    std::fs::write(PATH.join("layouts.json"), json).map_err(|e| e.to_string())?;
    Ok(count)
}

/// Puts the windows back, waiting up to 20 seconds for apps that are still starting.
#[tauri::command]
pub async fn restore_layout(workspace_id: String) -> Result<(), String> {
    let Some(mut waiting) = read().remove(&workspace_id) else { return Ok(()) };
    tauri::async_runtime::spawn_blocking(move || {
        for _ in 0..40 {
            let windows = windows_by_program();
            waiting.retain(|(program, show, normal)| {
                let Some(&window) = windows.get(program) else { return true };
                let p = Placement {
                    length: std::mem::size_of::<Placement>() as u32,
                    show: *show,
                    normal: *normal,
                    min: [-1, -1],
                    max: [-1, -1],
                    ..Default::default()
                };
                unsafe { SetWindowPlacement(window, &p) };
                false
            });
            if waiting.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    })
    .await
    .map_err(|e| e.to_string())
}
