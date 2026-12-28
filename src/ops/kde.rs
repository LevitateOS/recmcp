//! User-scoped KDE Plasma 6 personalization and System Settings operations
//! (feature `system`).
//!
//! Every operation runs as the calling account (`Who::Person`) without root.
//! Changes are registered in `OPS` with `changes: true` so `ask::need` enforces
//! confirmation, HMAC-sealed `requestState` binding, `--strict`, and
//! `--host-asks` before any KDE command runs.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::ops::{
    bad_request, failed, tool, Answer, Argument, Call, Context, Ctx, Kind, Op, Own, Prepared,
    Read as OpRead, Who,
};
use crate::wire::Failure;

/// How long one KDE CLI command batch may take.
const KDE_LIMIT: Duration = Duration::from_secs(30);
const STDOUT_CAP: usize = 1024 * 1024;
const STDERR_CAP: usize = 64 * 1024;
const POLL_MILLIS: i32 = 20;
const GRACE: Duration = Duration::from_millis(200);

/// Marker binary uniquely identifying a KDE Plasma 6 desktop installation
/// (`plasma-workspace`), as opposed to standalone KDE apps (which only bring
/// `kwriteconfig6`).
const PLASMA_MARKER: &str = "plasma-apply-lookandfeel";

/// Allowed KDE Plasma 6 config files for read access (`kde_setting_get`).
pub(crate) const READABLE_FILES: &[&str] = &[
    "kdeglobals",
    "kwinrc",
    "kwinrulesrc",
    "plasmarc",
    "plasmashellrc",
    "plasma-org.kde.plasma.desktop-appletsrc",
    "kcminputrc",
    "kxkbrc",
    "kglobalshortcutsrc",
    "kscreenlockerrc",
    "ksmserverrc",
    "powerdevilrc",
    "powermanagementprofilesrc",
    "baloofilerc",
    "krunnerrc",
    "kactivitymanagerdrc",
    "dolphinrc",
    "klipperrc",
    "kaccessrc",
    "kcmfonts",
    "systemsettingsrc",
    "plasma-localerc",
    "ktimezonedrc",
    "klaunchrc",
    "ksplashrc",
    "kiorc",
    "touchpadrc",
    "kwalletrc",
];

/// Allowed KDE Plasma 6 config files for write/delete access (`kde_setting_set`).
/// `kwalletrc`, `kglobalshortcutsrc`, `kwinrulesrc`, `ktimezonedrc`, and
/// `plasma-org.kde.plasma.desktop-appletsrc` stay read-only here to avoid
/// credential changes, arbitrary shortcut execution bindings, or layout
/// corruption.
pub(crate) const WRITABLE_FILES: &[&str] = &[
    "kdeglobals",
    "kwinrc",
    "plasmarc",
    "plasmashellrc",
    "kcminputrc",
    "kxkbrc",
    "kscreenlockerrc",
    "ksmserverrc",
    "powerdevilrc",
    "powermanagementprofilesrc",
    "baloofilerc",
    "krunnerrc",
    "kactivitymanagerdrc",
    "dolphinrc",
    "klipperrc",
    "kaccessrc",
    "kcmfonts",
    "systemsettingsrc",
    "plasma-localerc",
    "klaunchrc",
    "ksplashrc",
    "kiorc",
    "touchpadrc",
];

/// Wallpaper fill modes supported by `plasma-apply-wallpaperimage --fill-mode`.
pub(crate) const WALLPAPER_FILL_MODES: &[&str] = &[
    "stretch",
    "preserveAspectFit",
    "preserveAspectCrop",
    "tile",
    "tileVertically",
    "tileHorizontally",
    "pad",
];

/// Panel edge locations supported by Plasma 6 `evaluateScript`.
pub(crate) const PANEL_LOCATIONS: &[&str] = &["top", "bottom", "left", "right"];
/// Panel alignments supported by Plasma 6 `evaluateScript`.
pub(crate) const PANEL_ALIGNMENTS: &[&str] = &["left", "center", "right"];
/// Panel hiding modes supported by Plasma 6 `evaluateScript`.
pub(crate) const PANEL_HIDING: &[&str] = &["none", "autohide", "dodgewindows", "windowsgobelow"];
/// Types accepted by `kwriteconfig6 --type`.
pub(crate) const SETTING_TYPES: &[&str] = &["string", "bool", "int", "double", "path", "list"];
/// KScreen rotations accepted by `kscreen-doctor`.
pub(crate) const DISPLAY_ROTATIONS: &[&str] = &["none", "normal", "left", "right", "inverted"];
/// Power profiles accepted by `powerprofilesctl`.
pub(crate) const POWER_PROFILES: &[&str] = &["power-saver", "balanced", "performance"];
/// Built-in OS color scheme presets matching `recipes/os-facts.rhai`.
pub(crate) const COLOR_SCHEME_PRESETS: &[&str] = &[
    "acornos-dark",
    "acornos-light",
    "emberos-dark",
    "emberos-light",
    "levitateos-dark",
    "levitateos-light",
];
/// FreeDesktop icon theme categories accepted by `kde_icon_theme_save`.
pub(crate) const ICON_CATEGORIES: &[&str] = &[
    "apps",
    "places",
    "actions",
    "status",
    "devices",
    "mimetypes",
    "categories",
    "emblems",
];
/// Allowed palette keys in `kde_color_scheme_save`.
const PALETTE_KEYS: &[&str] = &[
    "surface",
    "surface_raised",
    "surface_sunken",
    "text",
    "text_muted",
    "accent",
    "highlight",
    "band",
    "on_band",
    "ok",
    "warn",
    "bad",
];

/// Font role mappings from tool JSON keys to `(group, key)` in `kdeglobals`.
pub(crate) const FONT_ROLES: &[(&str, &str, &str)] = &[
    ("general", "General", "font"),
    ("fixed", "General", "fixed"),
    ("smallest_readable", "General", "smallestReadableFont"),
    ("toolbar", "General", "toolBarFont"),
    ("menu", "General", "menuFont"),
    ("window_title", "WM", "activeFont"),
];

pub static OPS: &[Op] = &[
    Op {
        name: "kde.look_set",
        arguments: &[Argument::new("spec", Kind::Other(pass_object))],
        who: Who::Person,
        answer: Answer::Json,
        changes: true,
        build: build_look_set,
    },
    Op {
        name: "kde.color_scheme_save",
        arguments: &[Argument::new("spec", Kind::Other(pass_object))],
        who: Who::Person,
        answer: Answer::Json,
        changes: true,
        build: build_color_scheme_save,
    },
    Op {
        name: "kde.wallpaper_save",
        arguments: &[Argument::new("spec", Kind::Other(pass_object))],
        who: Who::Person,
        answer: Answer::Json,
        changes: true,
        build: build_wallpaper_save,
    },
    Op {
        name: "kde.icon_theme_save",
        arguments: &[Argument::new("spec", Kind::Other(pass_object))],
        who: Who::Person,
        answer: Answer::Json,
        changes: true,
        build: build_icon_theme_save,
    },
    Op {
        name: "kde.setting_set",
        arguments: &[
            Argument::new("file", Kind::Other(check_writable_file)),
            Argument::new("groups", Kind::Other(check_groups)),
            Argument::new("key", Kind::Other(check_key)),
            Argument::new("value", Kind::Other(pass_string)).optional(),
            Argument::new("type", Kind::Other(check_setting_type)).optional(),
            Argument::new("delete", Kind::Bool).optional(),
            Argument::new("reload", Kind::Bool).optional(),
        ],
        who: Who::Person,
        answer: Answer::Json,
        changes: true,
        build: build_setting_set,
    },
    Op {
        name: "kde.display_set",
        arguments: &[
            Argument::new("output", Kind::Other(check_output_name)),
            Argument::new("enable", Kind::Bool).optional(),
            Argument::new("mode", Kind::Other(check_mode)).optional(),
            Argument::new("scale", Kind::Other(check_scale)).optional(),
            Argument::new("rotation", Kind::Other(check_rotation)).optional(),
        ],
        who: Who::Person,
        answer: Answer::Json,
        changes: true,
        build: build_display_set,
    },
    Op {
        name: "kde.power_set",
        arguments: &[Argument::new("profile", Kind::Other(check_power_profile))],
        who: Who::Person,
        answer: Answer::Json,
        changes: true,
        build: build_power_set,
    },
];

// ------------------------------------------------------------------ detection

/// Whether KDE Plasma 6 is installed on this system (honouring
/// `RECMCP_KDE_BIN_DIR` under `--dev`).
pub(crate) fn available() -> bool {
    if let Some(dir) = crate::kde_bin_dir_stand_in() {
        return dir.join(PLASMA_MARKER).is_file();
    }
    Path::new(&tool(PLASMA_MARKER)).is_file()
}

/// Resolve a KDE/session helper binary. When `RECMCP_KDE_BIN_DIR` is set under
/// `--dev`, resolution is strictly confined to that directory so dev checks
/// never leak to host binaries.
pub(crate) fn resolve_bin(name: &str, dev: bool) -> Option<PathBuf> {
    if dev {
        if let Some(dir) = crate::kde_bin_dir_stand_in() {
            let p = dir.join(name);
            return p.is_file().then_some(p);
        }
    }
    let p = PathBuf::from(tool(name));
    p.is_file().then_some(p)
}

/// Resolve the Qt6 D-Bus CLI (`qdbus6`, then `qdbus-qt6`).
pub(crate) fn resolve_qdbus(dev: bool) -> Option<PathBuf> {
    resolve_bin("qdbus6", dev).or_else(|| resolve_bin("qdbus-qt6", dev))
}

/// Summary of which KDE Plasma 6 helper binaries exist here.
pub(crate) fn tool_availability(dev: bool) -> Value {
    let has = |name: &str| resolve_bin(name, dev).is_some();
    json!({
        "plasma-apply-lookandfeel": has("plasma-apply-lookandfeel"),
        "plasma-apply-colorscheme": has("plasma-apply-colorscheme"),
        "plasma-apply-wallpaperimage": has("plasma-apply-wallpaperimage"),
        "plasma-apply-cursortheme": has("plasma-apply-cursortheme"),
        "plasma-apply-desktoptheme": has("plasma-apply-desktoptheme"),
        "kreadconfig6": has("kreadconfig6"),
        "kwriteconfig6": has("kwriteconfig6"),
        "qdbus6": resolve_qdbus(dev).is_some(),
        "dbus-send": has("dbus-send"),
        "kscreen-doctor": has("kscreen-doctor"),
        "powerprofilesctl": has("powerprofilesctl"),
    })
}

/// User's XDG config directory (`$XDG_CONFIG_HOME`, else `$HOME/.config`).
pub(crate) fn config_dir() -> Option<PathBuf> {
    desktop_var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|h| h.join(".config"))
        })
}

/// User's XDG data directory (`$XDG_DATA_HOME`, else `$HOME/.local/share`).
pub(crate) fn data_dir() -> Option<PathBuf> {
    desktop_var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|h| h.join(".local/share"))
        })
}

/// User's XDG cache directory (`$XDG_CACHE_HOME`, else `$HOME/.cache`).
pub(crate) fn cache_dir() -> Option<PathBuf> {
    desktop_var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|h| h.join(".cache"))
        })
}

/// XDG data search directories (user first, then `$XDG_DATA_DIRS` or defaults).
pub(crate) fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = data_dir() {
        dirs.push(d);
    }
    if let Some(raw) = desktop_var("XDG_DATA_DIRS") {
        for part in std::env::split_paths(raw) {
            if part.is_absolute() && !dirs.contains(&part) {
                dirs.push(part);
            }
        }
    } else {
        for fallback in ["/usr/local/share", "/usr/share"] {
            let p = PathBuf::from(fallback);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

fn desktop_var(name: &str) -> Option<&str> {
    crate::desktop_env()
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

// ----------------------------------------------------------------- subprocess

/// Output of one KDE user-scoped command.
pub(crate) struct CmdOut {
    pub(crate) ok: bool,
    pub(crate) code: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Run a KDE user-scoped command with the remembered desktop session variables,
/// `LC_ALL=C`, `current_dir("/")`, no stdin, bounded stdout/stderr, and a hard
/// deadline.
pub(crate) fn run_cmd(bin: &Path, args: &[String], deadline: Instant) -> Result<CmdOut, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .current_dir("/")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    for (k, v) in crate::desktop_env() {
        cmd.env(k, v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run `{}`: {e}", bin.display()))?;
    let group = child.id() as i32;
    let stdout = child.stdout.take().ok_or("missing stdout pipe")?;
    let stderr = child.stderr.take().ok_or("missing stderr pipe")?;
    let out_fd = stdout.as_raw_fd();
    let err_fd = stderr.as_raw_fd();
    for fd in [out_fd, err_fd] {
        unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    }
    let mut out_buf = Vec::new();
    let mut err_buf = Vec::new();
    let mut out_open = true;
    let mut err_open = true;
    let mut status = None;
    let mut ended = None;
    let mut timed_out = false;
    let mut too_big = false;
    loop {
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(st)) => {
                    status = Some(st);
                    ended = Some(Instant::now());
                }
                Ok(None) => {}
                Err(e) => {
                    unsafe { libc::kill(-group, libc::SIGKILL) };
                    let _ = child.wait();
                    return Err(format!("could not wait for `{}`: {e}", bin.display()));
                }
            }
        }
        if let Some(at) = ended {
            if (!out_open && !err_open) || at.elapsed() > GRACE {
                break;
            }
        }
        if Instant::now() >= deadline {
            timed_out = status.is_none();
            if timed_out {
                break;
            }
        }
        let mut fds = [
            libc::pollfd {
                fd: if out_open { out_fd } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if err_open { err_fd } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, POLL_MILLIS) } > 0 {
            if fds[0].revents != 0 {
                match drain_nonblock(out_fd, &mut out_buf, STDOUT_CAP, false) {
                    1 => {}
                    0 => out_open = false,
                    _ => {
                        too_big = true;
                        break;
                    }
                }
            }
            if fds[1].revents != 0 && drain_nonblock(err_fd, &mut err_buf, STDERR_CAP, true) != 1 {
                err_open = false;
            }
        }
    }
    if timed_out || too_big || (ended.is_some() && (out_open || err_open)) {
        unsafe { libc::kill(-group, libc::SIGKILL) };
        if status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    if timed_out {
        return Err(format!("`{}` timed out.", bin.display()));
    }
    if too_big {
        return Err(format!(
            "`{}` wrote more than {} KiB.",
            bin.display(),
            STDOUT_CAP / 1024
        ));
    }
    let st = status.ok_or_else(|| format!("`{}` did not finish.", bin.display()))?;
    Ok(CmdOut {
        ok: st.success() && st.signal().is_none(),
        code: st.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out_buf).into_owned(),
        stderr: String::from_utf8_lossy(&err_buf).into_owned(),
    })
}

/// 1 = open, 0 = closed, -1 = over cap (when not discarding).
fn drain_nonblock(fd: i32, into: &mut Vec<u8>, cap: usize, discard: bool) -> i32 {
    let mut chunk = [0u8; 8192];
    loop {
        let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n > 0 {
            let n = n as usize;
            let room = cap.saturating_sub(into.len());
            if n > room && !discard {
                return -1;
            }
            into.extend_from_slice(&chunk[..n.min(room)]);
            continue;
        }
        if n == 0 {
            return 0;
        }
        match std::io::Error::last_os_error().kind() {
            std::io::ErrorKind::Interrupted => continue,
            std::io::ErrorKind::WouldBlock => return 1,
            _ => return 0,
        }
    }
}

/// Read one key from a KDE config file via `kreadconfig6`.
pub(crate) fn kreadconfig(
    dev: bool,
    file: &str,
    groups: &[String],
    key: &str,
    default: Option<&str>,
) -> Result<Option<String>, String> {
    let bin = resolve_bin("kreadconfig6", dev)
        .ok_or_else(|| "kreadconfig6 is not installed on this system.".to_string())?;
    let mut args = vec!["--file".to_string(), file.to_string()];
    for g in groups {
        args.push("--group".to_string());
        args.push(g.clone());
    }
    args.push("--key".to_string());
    args.push(key.to_string());
    if let Some(d) = default {
        args.push("--default".to_string());
        args.push(d.to_string());
    }
    let out = run_cmd(&bin, &args, Instant::now() + KDE_LIMIT)?;
    if !out.ok {
        return Err(format!(
            "kreadconfig6 failed (exit {}): {}",
            out.code,
            first_err(&out)
        ));
    }
    let val = out.stdout.trim_end_matches(['\r', '\n']);
    if val.is_empty() && default.is_none() {
        Ok(None)
    } else {
        Ok(Some(val.to_string()))
    }
}

fn first_err(out: &CmdOut) -> String {
    let s = out.stderr.trim();
    if !s.is_empty() {
        s.to_string()
    } else {
        out.stdout.trim().to_string()
    }
}

/// Best-effort live reload notification for `KGlobalSettings.notifyChange`.
/// Types: 0=PaletteChanged, 1=FontChanged, 2=StyleChanged, 4=IconChanged, 5=CursorChanged.
fn notify_global_settings(dev: bool, change_type: i32, deadline: Instant) -> Value {
    if let Some(qdbus) = resolve_qdbus(dev) {
        let args = vec![
            "org.kde.KGlobalSettings".to_string(),
            "/KGlobalSettings".to_string(),
            "org.kde.KGlobalSettings.notifyChange".to_string(),
            change_type.to_string(),
            "0".to_string(),
        ];
        return match run_cmd(&qdbus, &args, deadline) {
            Ok(out) if out.ok => json!({"status": "sent", "via": "qdbus"}),
            Ok(out) => json!({"status": "failed", "via": "qdbus", "detail": first_err(&out)}),
            Err(e) => json!({"status": "failed", "via": "qdbus", "detail": e}),
        };
    }
    if let Some(dbus_send) = resolve_bin("dbus-send", dev) {
        let args = vec![
            "--session".to_string(),
            "--type=signal".to_string(),
            "/KGlobalSettings".to_string(),
            "org.kde.KGlobalSettings.notifyChange".to_string(),
            format!("int32:{change_type}"),
            "int32:0".to_string(),
        ];
        return match run_cmd(&dbus_send, &args, deadline) {
            Ok(out) if out.ok => json!({"status": "sent", "via": "dbus-send"}),
            Ok(out) => json!({"status": "failed", "via": "dbus-send", "detail": first_err(&out)}),
            Err(e) => json!({"status": "failed", "via": "dbus-send", "detail": e}),
        };
    }
    json!({"status": "unavailable", "detail": "Neither qdbus6/qdbus-qt6 nor dbus-send is installed; kwriteconfig6 --notify was used instead."})
}

fn notify_kwin(dev: bool, deadline: Instant) -> Value {
    let Some(qdbus) = resolve_qdbus(dev) else {
        return json!({"status": "unavailable", "detail": "qdbus6/qdbus-qt6 is not installed; restart KWin or log out to apply all changes."});
    };
    let args = vec![
        "org.kde.KWin".to_string(),
        "/KWin".to_string(),
        "reconfigure".to_string(),
    ];
    match run_cmd(&qdbus, &args, deadline) {
        Ok(out) if out.ok => json!({"status": "sent", "via": "qdbus"}),
        Ok(out) => json!({"status": "failed", "via": "qdbus", "detail": first_err(&out)}),
        Err(e) => json!({"status": "failed", "via": "qdbus", "detail": e}),
    }
}

fn notify_screenlocker(dev: bool, deadline: Instant) -> Value {
    let Some(qdbus) = resolve_qdbus(dev) else {
        return json!({"status": "unavailable", "detail": "qdbus6/qdbus-qt6 is not installed."});
    };
    let args = vec![
        "org.freedesktop.ScreenSaver".to_string(),
        "/ScreenSaver".to_string(),
        "configure".to_string(),
    ];
    match run_cmd(&qdbus, &args, deadline) {
        Ok(out) if out.ok => json!({"status": "sent", "via": "qdbus"}),
        Ok(out) => json!({"status": "failed", "via": "qdbus", "detail": first_err(&out)}),
        Err(e) => json!({"status": "failed", "via": "qdbus", "detail": e}),
    }
}

fn reload_for_setting(dev: bool, file: &str, groups: &[String], deadline: Instant) -> Value {
    match file {
        "kwinrc" => notify_kwin(dev, deadline),
        "kscreenlockerrc" => notify_screenlocker(dev, deadline),
        "kdeglobals" => {
            let group = groups.first().map(String::as_str).unwrap_or("");
            let code = match group {
                "Icons" => 4,
                "WM" => 1,
                "KDE" => 2,
                _ => 0,
            };
            notify_global_settings(dev, code, deadline)
        }
        "kcminputrc" => notify_global_settings(dev, 5, deadline),
        _ => json!({"status": "notify_flag", "detail": "kwriteconfig6 --notify was sent."}),
    }
}

// ------------------------------------------------------------ discovery reads

/// List installed icon themes from standard XDG icon directories.
pub(crate) fn list_icon_themes() -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut themes = Vec::new();
    for base in data_dirs() {
        let icons = base.join("icons");
        let Ok(entries) = fs::read_dir(&icons) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(id) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if id.starts_with('.') || id == "default" || !path.is_dir() {
                continue;
            }
            let index = path.join("index.theme");
            let Ok(text) = read_small_text(&index, 64 * 1024) else {
                continue;
            };
            let mut in_section = false;
            let mut display_name = None;
            let mut hidden = false;
            let mut has_dirs = false;
            for line in text.lines() {
                let t = line.trim();
                if t.starts_with('[') && t.ends_with(']') {
                    in_section = t == "[Icon Theme]";
                } else if in_section {
                    if let Some(v) = t.strip_prefix("Name=") {
                        if display_name.is_none() {
                            display_name = Some(v.trim().to_string());
                        }
                    } else if let Some(v) = t.strip_prefix("Hidden=") {
                        hidden = v.trim().eq_ignore_ascii_case("true");
                    } else if let Some(v) = t.strip_prefix("Directories=") {
                        has_dirs = !v.trim().is_empty();
                    }
                }
            }
            if !hidden && has_dirs && seen.insert(id.to_string()) {
                themes.push(json!({
                    "id": id,
                    "name": display_name.unwrap_or_else(|| id.to_string()),
                }));
            }
        }
    }
    themes.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    themes
}

/// Check whether an icon theme id exists in XDG icon directories.
pub(crate) fn icon_theme_exists(id: &str) -> bool {
    data_dirs().iter().any(|base| {
        let p = base.join("icons").join(id);
        p.is_dir() && p.join("index.theme").is_file()
    })
}

/// List installed wallpaper packages/images from XDG wallpaper directories.
pub(crate) fn list_wallpapers() -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    for base in data_dirs() {
        let dir = base.join("wallpapers");
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.starts_with('.') || !seen.insert(name.to_string()) {
                continue;
            }
            if let Ok(meta) = fs::metadata(&path) {
                if meta.is_dir() || meta.is_file() {
                    found.push(json!({
                        "name": name,
                        "path": path.to_string_lossy(),
                        "kind": if meta.is_dir() { "package" } else { "image" },
                    }));
                }
            }
        }
    }
    found.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    found
}

/// Extract active wallpaper `Image=` lines from `plasma-org.kde.plasma.desktop-appletsrc`.
pub(crate) fn read_active_wallpapers() -> Vec<String> {
    let Some(cfg) = config_dir() else {
        return Vec::new();
    };
    let Ok(text) = read_small_text(&cfg.join("plasma-org.kde.plasma.desktop-appletsrc"), 256 * 1024)
    else {
        return Vec::new();
    };
    let mut imgs = Vec::new();
    let mut in_wallpaper = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_wallpaper = t.contains("[Wallpaper][");
        } else if in_wallpaper {
            if let Some(val) = t.strip_prefix("Image=") {
                let v = val.trim();
                if !v.is_empty() && !imgs.iter().any(|x| x == v) {
                    imgs.push(v.to_string());
                }
            }
        }
    }
    imgs
}

/// Summarize panels found in `plasma-org.kde.plasma.desktop-appletsrc` and `plasmashellrc`.
pub(crate) fn read_panels() -> Vec<Value> {
    let Some(cfg) = config_dir() else {
        return Vec::new();
    };
    let applets = read_small_text(&cfg.join("plasma-org.kde.plasma.desktop-appletsrc"), 256 * 1024)
        .unwrap_or_default();
    let shell = read_small_text(&cfg.join("plasmashellrc"), 128 * 1024).unwrap_or_default();

    let mut panel_ids: Vec<(String, Map<String, Value>)> = Vec::new();
    let mut cur_id: Option<String> = None;
    let mut cur_plugin = String::new();
    let mut cur_loc = String::new();
    let mut cur_form = String::new();

    let flush = |id: &mut Option<String>,
                 plugin: &mut String,
                 loc: &mut String,
                 form: &mut String,
                 out: &mut Vec<(String, Map<String, Value>)>| {
        if let Some(pid) = id.take() {
            if plugin.contains("panel") {
                let mut m = Map::new();
                m.insert("id".to_string(), json!(pid));
                if !loc.is_empty() {
                    m.insert("location".to_string(), json!(location_word(loc)));
                }
                if !form.is_empty() {
                    m.insert("formfactor".to_string(), json!(form.clone()));
                }
                out.push((pid, m));
            }
        }
        plugin.clear();
        loc.clear();
        form.clear();
    };

    for line in applets.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            flush(&mut cur_id, &mut cur_plugin, &mut cur_loc, &mut cur_form, &mut panel_ids);
            if let Some(rest) = t.strip_prefix("[Containments][").and_then(|s| s.strip_suffix(']')) {
                if !rest.contains('[') && rest.chars().all(|c| c.is_ascii_digit()) {
                    cur_id = Some(rest.to_string());
                }
            }
        } else if cur_id.is_some() {
            if let Some(v) = t.strip_prefix("plugin=") {
                cur_plugin = v.trim().to_string();
            } else if let Some(v) = t.strip_prefix("location=") {
                cur_loc = v.trim().to_string();
            } else if let Some(v) = t.strip_prefix("formfactor=") {
                cur_form = v.trim().to_string();
            }
        }
    }
    flush(&mut cur_id, &mut cur_plugin, &mut cur_loc, &mut cur_form, &mut panel_ids);

    // Enrich with floating, visibility, alignment, and thickness from plasmashellrc.
    let mut active_panel: Option<String> = None;
    let mut is_defaults = false;
    for line in shell.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            active_panel = None;
            is_defaults = false;
            if let Some(rest) = t.strip_prefix("[PlasmaViews][Panel ") {
                if let Some((pid, tail)) = rest.split_once(']') {
                    active_panel = Some(pid.to_string());
                    is_defaults = tail == "[Defaults]";
                }
            }
        } else if let Some(ref pid) = active_panel {
            if let Some((_, map)) = panel_ids.iter_mut().find(|(id, _)| id == pid) {
                if is_defaults {
                    if let Some(v) = t.strip_prefix("thickness=") {
                        if let Ok(n) = v.trim().parse::<u64>() {
                            map.insert("height".to_string(), json!(n));
                        }
                    }
                } else if let Some(v) = t.strip_prefix("floating=") {
                    let v = v.trim();
                    map.insert(
                        "floating".to_string(),
                        json!(v == "1" || v.eq_ignore_ascii_case("true")),
                    );
                } else if let Some(v) = t.strip_prefix("panelVisibility=") {
                    map.insert("visibility".to_string(), json!(visibility_word(v.trim())));
                } else if let Some(v) = t.strip_prefix("alignment=") {
                    map.insert("alignment".to_string(), json!(alignment_word(v.trim())));
                }
            }
        }
    }
    panel_ids.into_iter().map(|(_, m)| Value::Object(m)).collect()
}

fn location_word(code: &str) -> &str {
    match code {
        "3" => "top",
        "4" => "bottom",
        "5" => "left",
        "6" => "right",
        "0" | "1" | "2" => "floating",
        other => other,
    }
}

fn visibility_word(code: &str) -> &str {
    match code {
        "0" => "none",
        "1" => "autohide",
        "2" => "dodgewindows",
        "3" => "windowsgobelow",
        other => other,
    }
}

fn alignment_word(code: &str) -> &str {
    match code {
        "1" => "left",
        "2" => "right",
        "132" => "center",
        other => other,
    }
}

fn read_small_text(path: &Path, limit: u64) -> Result<String, String> {
    let f = fs::File::open(path).map_err(|e| e.to_string())?;
    let meta = f.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err("not a small regular file".to_string());
    }
    let mut buf = String::new();
    f.take(limit)
        .read_to_string(&mut buf)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

// ----------------------------------------------------------------- validation

pub(crate) fn safe_token(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && !s.starts_with('-')
        && !s.contains("..")
        && s.chars().all(|c| !c.is_control())
}

pub(crate) fn validate_theme_id(name: &str, label: &str) -> Result<(), Failure> {
    if !safe_token(name, 128) || name.contains('/') || name.contains('\\') {
        return Err(bad_request(format!(
            "`{label}` must be a theme identifier (no `/`, no leading `-`, max 128 chars)."
        )));
    }
    Ok(())
}

pub(crate) fn validate_accent_color(raw: &str) -> Result<(), Failure> {
    if let Some(hex) = raw.strip_prefix('#') {
        if (hex.len() == 6 || hex.len() == 3) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(());
        }
        return Err(bad_request(
            "`accent_color` hex values must be `#RGB` or `#RRGGBB`.",
        ));
    }
    if !raw.is_empty() && raw.len() <= 40 && raw.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Ok(());
    }
    Err(bad_request(
        "`accent_color` must be a hex color (`#RRGGBB`) or an SVG color name (letters only).",
    ))
}

pub(crate) fn validate_wallpaper_path(raw: &str) -> Result<(), Failure> {
    if !raw.starts_with('/') || raw.len() > 1024 || raw.chars().any(char::is_control) {
        return Err(bad_request(
            "`wallpaper` must be an absolute path without control characters.",
        ));
    }
    let path = Path::new(raw);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(bad_request("`wallpaper` must not contain `..` segments."));
    }
    let meta = fs::metadata(path)
        .map_err(|e| bad_request(format!("`wallpaper` path is not accessible: {e}.")))?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(bad_request(
            "`wallpaper` must be an image file or an installed wallpaper package directory.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_font_spec(raw: &str, role: &str) -> Result<(), Failure> {
    if raw.is_empty() || raw.len() > 200 || raw.starts_with('-') || raw.chars().any(char::is_control) {
        return Err(bad_request(format!(
            "`fonts.{role}` must be a plain Qt font string (max 200 chars, no control characters)."
        )));
    }
    Ok(())
}

pub(crate) fn validate_readable_file(s: &str) -> Result<(), Failure> {
    if !READABLE_FILES.contains(&s) {
        return Err(bad_request(format!(
            "`file` must be one of the allowed KDE config files: {}.",
            READABLE_FILES.join(", ")
        )));
    }
    Ok(())
}

fn check_writable_file(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_request("`file` must be text."))?;
    if !WRITABLE_FILES.contains(&s) {
        return Err(bad_request(format!(
            "`file` `{s}` is not writable through recmcp. Allowed: {}.",
            WRITABLE_FILES.join(", ")
        )));
    }
    Ok(v.clone())
}

pub(crate) fn validate_groups_slice(groups: &[String]) -> Result<(), Failure> {
    if groups.is_empty() || groups.len() > 6 {
        return Err(bad_request("`groups` must contain 1 to 6 group names."));
    }
    for g in groups {
        if g.is_empty()
            || g.len() > 80
            || g.starts_with('-')
            || g.chars()
                .any(|c| c.is_control() || matches!(c, '[' | ']' | '=' | '/'))
        {
            return Err(bad_request(format!(
                "Invalid group name `{g}`: 1-80 plain characters, no leading `-`, `[`, `]`, `=`, or `/`."
            )));
        }
    }
    Ok(())
}

fn check_groups(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let arr = v
        .as_array()
        .ok_or_else(|| bad_request("`groups` must be an array of strings."))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| bad_request("`groups` items must be strings."))?;
        out.push(s.to_string());
    }
    validate_groups_slice(&out)?;
    Ok(v.clone())
}

pub(crate) fn validate_key_name(key: &str) -> Result<(), Failure> {
    if key.is_empty()
        || key.len() > 120
        || key.starts_with('-')
        || key
            .chars()
            .any(|c| c.is_control() || matches!(c, '[' | ']' | '='))
    {
        return Err(bad_request(
            "`key` must be 1-120 plain characters without leading `-`, `[`, `]`, or `=`.",
        ));
    }
    Ok(())
}

fn check_key(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_request("`key` must be text."))?;
    validate_key_name(s)?;
    Ok(v.clone())
}

fn check_setting_type(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_request("`type` must be text."))?;
    if !SETTING_TYPES.contains(&s) {
        return Err(bad_request(format!(
            "`type` must be one of: {}.",
            SETTING_TYPES.join(", ")
        )));
    }
    Ok(v.clone())
}

pub(crate) fn validate_setting_value(val: &str, typ: &str) -> Result<(), Failure> {
    if val.len() > 512 || val.chars().any(char::is_control) {
        return Err(bad_request(
            "`value` must be plain text (at most 512 bytes, no control characters).",
        ));
    }
    match typ {
        "bool" if val != "true" && val != "false" => {
            Err(bad_request("With `type` `bool`, `value` must be `true` or `false`."))
        }
        "int" if val.parse::<i64>().is_err() => {
            Err(bad_request("With `type` `int`, `value` must be a whole number."))
        }
        "double" if !val.parse::<f64>().is_ok_and(f64::is_finite) => {
            Err(bad_request("With `type` `double`, `value` must be a finite number."))
        }
        "path" => {
            if !(val.starts_with('/') || val.starts_with("$HOME/") || val.starts_with("~/"))
                || Path::new(val)
                    .components()
                    .any(|c| matches!(c, Component::ParentDir))
            {
                Err(bad_request(
                    "With `type` `path`, `value` must start with `/`, `$HOME/`, or `~/` and contain no `..`.",
                ))
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

fn check_output_name(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_request("`output` must be text."))?;
    if s.is_empty()
        || s.len() > 64
        || s.starts_with('-')
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(bad_request(
            "`output` must be a connector name such as `HDMI-A-1` or `eDP-1`.",
        ));
    }
    Ok(v.clone())
}

fn check_mode(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_request("`mode` must be text."))?;
    let is_id = !s.is_empty() && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit());
    let is_res = {
        let (res, hz) = match s.split_once('@') {
            Some((r, h)) => (r, Some(h)),
            None => (s, None),
        };
        let res_ok = res.split_once('x').is_some_and(|(w, h)| {
            !w.is_empty()
                && !h.is_empty()
                && w.bytes().all(|b| b.is_ascii_digit())
                && h.bytes().all(|b| b.is_ascii_digit())
                && w.parse::<u32>().is_ok_and(|n| (320..=16384).contains(&n))
                && h.parse::<u32>().is_ok_and(|n| (200..=16384).contains(&n))
        });
        let hz_ok = hz.is_none_or(|h| h.parse::<f64>().is_ok_and(|n| n.is_finite() && (1.0..=1000.0).contains(&n)));
        res_ok && hz_ok
    };
    if is_id || is_res {
        Ok(v.clone())
    } else {
        Err(bad_request(
            "`mode` must be a mode index (e.g. `1`) or `WxH` / `WxH@Hz` (e.g. `1920x1080@60`).",
        ))
    }
}

fn check_scale(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let n = v
        .as_f64()
        .ok_or_else(|| bad_request("`scale` must be a number between 0.5 and 4.0."))?;
    if !n.is_finite() || !(0.5..=4.0).contains(&n) {
        return Err(bad_request("`scale` must be between 0.5 and 4.0."));
    }
    Ok(v.clone())
}

fn check_rotation(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_request("`rotation` must be text."))?;
    if !DISPLAY_ROTATIONS.contains(&s) {
        return Err(bad_request(format!(
            "`rotation` must be one of: {}.",
            DISPLAY_ROTATIONS.join(", ")
        )));
    }
    Ok(v.clone())
}

fn check_power_profile(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_request("`profile` must be text."))?;
    if !POWER_PROFILES.contains(&s) {
        return Err(bad_request(format!(
            "`profile` must be one of: {}.",
            POWER_PROFILES.join(", ")
        )));
    }
    Ok(v.clone())
}

fn pass_object(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    if !v.is_object() {
        return Err(bad_request("`spec` must be an object."));
    }
    Ok(v.clone())
}

fn pass_string(_: &Op, _: &Argument, v: &Value) -> Result<Value, Failure> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_request("`value` must be text."))?;
    if s.len() > 512 || s.chars().any(char::is_control) {
        return Err(bad_request("`value` must be plain text (at most 512 bytes)."));
    }
    Ok(v.clone())
}

pub(crate) fn is_restricted_write(file: &str, groups: &[String]) -> bool {
    file == "kdeglobals"
        && groups
            .iter()
            .any(|g| g.eq_ignore_ascii_case("KDE Action Restrictions"))
}

pub(crate) fn is_screenlock_disable(file: &str, groups: &[String], key: &str, value: &str) -> bool {
    file == "kscreenlockerrc"
        && groups.len() == 1
        && groups[0] == "Daemon"
        && matches!(key, "Autolock" | "Lock" | "LockOnResume" | "LockOnStart" | "RequirePassword")
        && (value.eq_ignore_ascii_case("false") || value == "0")
}

/// Format a number cleanly for `kscreen-doctor output.<name>.scale.<val>`.
pub(crate) fn format_scale(n: f64) -> String {
    let s = format!("{n:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

// ------------------------------------------------------------------ op builds

/// One validated command step to execute under `Who::Person`.
#[derive(Debug, Clone)]
pub(crate) struct Step {
    pub(crate) label: String,
    pub(crate) bin: PathBuf,
    pub(crate) args: Vec<String>,
}

/// Validated look-and-feel plan: commands, human-readable descriptions, and
/// `KGlobalSettings.notifyChange` codes to emit afterwards.
pub(crate) struct LookPlan {
    pub(crate) steps: Vec<Step>,
    pub(crate) descriptions: Vec<String>,
    pub(crate) notify_codes: Vec<i32>,
}

/// Build the exact command sequence for a `kde_look_set` spec object.
pub(crate) fn plan_look_steps(
    spec: &Map<String, Value>,
    dev: bool,
) -> Result<LookPlan, Failure> {
    let mut steps = Vec::new();
    let mut descriptions = Vec::new();
    let mut notify_codes = Vec::new();

    let need_bin = |name: &str| -> Result<PathBuf, Failure> {
        resolve_bin(name, dev).ok_or_else(|| {
            failed(format!("`{name}` is not installed on this system, so this look-and-feel change cannot be applied."))
        })
    };
    let str_opt = |k: &str| spec.get(k).and_then(Value::as_str);
    let bool_opt = |k: &str| spec.get(k).and_then(Value::as_bool).unwrap_or(false);

    if let Some(gt) = str_opt("global_theme") {
        validate_theme_id(gt, "global_theme")?;
        let mut args = vec!["--apply".to_string(), gt.to_string()];
        let reset = bool_opt("reset_layout");
        if reset {
            args.push("--resetLayout".to_string());
        }
        steps.push(Step {
            label: "global_theme".to_string(),
            bin: need_bin("plasma-apply-lookandfeel")?,
            args,
        });
        descriptions.push(if reset {
            format!("Global theme -> {gt} (WARNING: resets panel and desktop widget layout!)")
        } else {
            format!("Global theme -> {gt}")
        });
    } else if bool_opt("reset_layout") {
        return Err(bad_request("`reset_layout` requires `global_theme`."));
    }

    let color_scheme = str_opt("color_scheme");
    let accent_color = str_opt("accent_color");
    if color_scheme.is_some() || accent_color.is_some() {
        let mut args = Vec::new();
        if let Some(cs) = color_scheme {
            validate_theme_id(cs, "color_scheme")?;
            args.push(cs.to_string());
            descriptions.push(format!("Color scheme -> {cs}"));
        }
        if let Some(ac) = accent_color {
            validate_accent_color(ac)?;
            args.push("--accent-color".to_string());
            args.push(ac.to_string());
            descriptions.push(format!("Accent color -> {ac}"));
        }
        steps.push(Step {
            label: "color_scheme".to_string(),
            bin: need_bin("plasma-apply-colorscheme")?,
            args,
        });
    }

    if let Some(dt) = str_opt("desktop_theme") {
        validate_theme_id(dt, "desktop_theme")?;
        steps.push(Step {
            label: "desktop_theme".to_string(),
            bin: need_bin("plasma-apply-desktoptheme")?,
            args: vec![dt.to_string()],
        });
        descriptions.push(format!("Plasma desktop style -> {dt}"));
    }

    let cursor_theme = str_opt("cursor_theme");
    let cursor_size = spec.get("cursor_size").and_then(Value::as_u64);
    if let Some(sz) = cursor_size {
        if !(12..=128).contains(&sz) {
            return Err(bad_request("`cursor_size` must be between 12 and 128."));
        }
    }
    if cursor_theme.is_some() || cursor_size.is_some() {
        if let Some(ct) = cursor_theme {
            validate_theme_id(ct, "cursor_theme")?;
            let mut args = vec![ct.to_string()];
            if let Some(sz) = cursor_size {
                args.push("--size".to_string());
                args.push(sz.to_string());
                descriptions.push(format!("Cursor -> {ct} (size {sz})"));
            } else {
                descriptions.push(format!("Cursor theme -> {ct}"));
            }
            steps.push(Step {
                label: "cursor_theme".to_string(),
                bin: need_bin("plasma-apply-cursortheme")?,
                args,
            });
        } else if let Some(sz) = cursor_size {
            if let Ok(Some(cur)) =
                kreadconfig(dev, "kcminputrc", &["Mouse".to_string()], "cursorTheme", None)
            {
                if safe_token(&cur, 128) && !cur.contains('/') {
                    steps.push(Step {
                        label: "cursor_size".to_string(),
                        bin: need_bin("plasma-apply-cursortheme")?,
                        args: vec![cur, "--size".to_string(), sz.to_string()],
                    });
                } else {
                    steps.push(kwrite_step(&need_bin("kwriteconfig6")?, "cursor_size", "kcminputrc", "Mouse", "cursorSize", "int", &sz.to_string()));
                    notify_codes.push(5);
                }
            } else {
                steps.push(kwrite_step(&need_bin("kwriteconfig6")?, "cursor_size", "kcminputrc", "Mouse", "cursorSize", "int", &sz.to_string()));
                notify_codes.push(5);
            }
            descriptions.push(format!("Cursor size -> {sz}"));
        }
    }

    if let Some(it) = str_opt("icon_theme") {
        validate_theme_id(it, "icon_theme")?;
        if !icon_theme_exists(it) {
            return Err(bad_request(format!(
                "Icon theme `{it}` is not installed. Call `kde_look` with `what` `icon_themes` to list installed themes."
            )));
        }
        steps.push(kwrite_step(
            &need_bin("kwriteconfig6")?,
            "icon_theme",
            "kdeglobals",
            "Icons",
            "Theme",
            "string",
            it,
        ));
        notify_codes.push(4);
        descriptions.push(format!("Icon theme -> {it}"));
    }

    if let Some(ws) = str_opt("widget_style") {
        validate_theme_id(ws, "widget_style")?;
        steps.push(kwrite_step(
            &need_bin("kwriteconfig6")?,
            "widget_style",
            "kdeglobals",
            "KDE",
            "widgetStyle",
            "string",
            ws,
        ));
        notify_codes.push(2);
        descriptions.push(format!("Widget style -> {ws}"));
    }

    if let Some(wp) = str_opt("wallpaper") {
        validate_wallpaper_path(wp)?;
        let mut args = Vec::new();
        if let Some(mode) = str_opt("wallpaper_fill_mode") {
            if !WALLPAPER_FILL_MODES.contains(&mode) {
                return Err(bad_request(format!(
                    "`wallpaper_fill_mode` must be one of: {}.",
                    WALLPAPER_FILL_MODES.join(", ")
                )));
            }
            args.push("--fill-mode".to_string());
            args.push(mode.to_string());
            descriptions.push(format!("Wallpaper -> {wp} (fill: {mode})"));
        } else {
            descriptions.push(format!("Wallpaper -> {wp}"));
        }
        args.push(wp.to_string());
        steps.push(Step {
            label: "wallpaper".to_string(),
            bin: need_bin("plasma-apply-wallpaperimage")?,
            args,
        });
    } else if str_opt("wallpaper_fill_mode").is_some() {
        return Err(bad_request("`wallpaper_fill_mode` requires `wallpaper`."));
    }

    if let Some(fonts_val) = spec.get("fonts").filter(|v| !v.is_null()) {
        let fonts = fonts_val
            .as_object()
            .ok_or_else(|| bad_request("`fonts` must be an object."))?;
        if fonts.is_empty() {
            return Err(bad_request("`fonts` must specify at least one font role."));
        }
        let kw = need_bin("kwriteconfig6")?;
        let mut any_font = false;
        for (role, val) in fonts {
            let Some((_, group, key)) = FONT_ROLES.iter().find(|(r, _, _)| r == role) else {
                return Err(bad_request(format!(
                    "Unknown font role `{role}`. Allowed: general, fixed, smallest_readable, toolbar, menu, window_title."
                )));
            };
            let s = val
                .as_str()
                .ok_or_else(|| bad_request(format!("`fonts.{role}` must be text.")))?;
            validate_font_spec(s, role)?;
            steps.push(kwrite_step(&kw, &format!("fonts.{role}"), "kdeglobals", group, key, "string", s));
            descriptions.push(format!("Font ({role}) -> {s}"));
            any_font = true;
        }
        if any_font {
            notify_codes.push(1);
        }
    }

    if let Some(panel_val) = spec.get("panel").filter(|v| !v.is_null()) {
        let panel = panel_val
            .as_object()
            .ok_or_else(|| bad_request("`panel` must be an object."))?;
        let script = build_panel_script(panel, &mut descriptions)?;
        let qdbus = resolve_qdbus(dev).ok_or_else(|| {
            failed("qdbus6/qdbus-qt6 is not installed, so live panel layout changes cannot be applied.")
        })?;
        steps.push(Step {
            label: "panel".to_string(),
            bin: qdbus,
            args: vec![
                "org.kde.plasmashell".to_string(),
                "/PlasmaShell".to_string(),
                "org.kde.PlasmaShell.evaluateScript".to_string(),
                script,
            ],
        });
    }

    if steps.is_empty() {
        return Err(bad_request(
            "Provide at least one look-and-feel setting to change.",
        ));
    }
    notify_codes.sort_unstable();
    notify_codes.dedup();
    Ok(LookPlan {
        steps,
        descriptions,
        notify_codes,
    })
}

fn kwrite_step(
    bin: &Path,
    label: &str,
    file: &str,
    group: &str,
    key: &str,
    typ: &str,
    val: &str,
) -> Step {
    Step {
        label: label.to_string(),
        bin: bin.to_path_buf(),
        args: vec![
            "--file".to_string(),
            file.to_string(),
            "--group".to_string(),
            group.to_string(),
            "--key".to_string(),
            key.to_string(),
            "--type".to_string(),
            typ.to_string(),
            "--notify".to_string(),
            "--".to_string(),
            val.to_string(),
        ],
    }
}

/// Build a strictly static JavaScript snippet for `PlasmaShell.evaluateScript`.
/// Only enum-validated string literals and bounded integers are emitted.
fn build_panel_script(
    panel: &Map<String, Value>,
    descriptions: &mut Vec<String>,
) -> Result<String, Failure> {
    let mut stmts = Vec::new();
    let mut summary = Vec::new();
    for (k, v) in panel {
        match k.as_str() {
            "location" => {
                let s = v
                    .as_str()
                    .filter(|s| PANEL_LOCATIONS.contains(s))
                    .ok_or_else(|| {
                        bad_request(format!(
                            "`panel.location` must be one of: {}.",
                            PANEL_LOCATIONS.join(", ")
                        ))
                    })?;
                stmts.push(format!("p.location = \"{s}\";"));
                summary.push(format!("location={s}"));
            }
            "alignment" => {
                let s = v
                    .as_str()
                    .filter(|s| PANEL_ALIGNMENTS.contains(s))
                    .ok_or_else(|| {
                        bad_request(format!(
                            "`panel.alignment` must be one of: {}.",
                            PANEL_ALIGNMENTS.join(", ")
                        ))
                    })?;
                stmts.push(format!("p.alignment = \"{s}\";"));
                summary.push(format!("alignment={s}"));
            }
            "visibility" => {
                let s = v
                    .as_str()
                    .filter(|s| PANEL_HIDING.contains(s))
                    .ok_or_else(|| {
                        bad_request(format!(
                            "`panel.visibility` must be one of: {}.",
                            PANEL_HIDING.join(", ")
                        ))
                    })?;
                stmts.push(format!("p.hiding = \"{s}\";"));
                summary.push(format!("visibility={s}"));
            }
            "floating" => {
                let b = v
                    .as_bool()
                    .ok_or_else(|| bad_request("`panel.floating` must be true or false."))?;
                stmts.push(format!("p.floating = {};", if b { "true" } else { "false" }));
                summary.push(format!("floating={b}"));
            }
            "height" => {
                let n = v
                    .as_u64()
                    .filter(|n| (20..=120).contains(n))
                    .ok_or_else(|| {
                        bad_request("`panel.height` must be a whole number from 20 to 120.")
                    })?;
                stmts.push(format!("p.height = {n};"));
                summary.push(format!("height={n}"));
            }
            other => {
                return Err(bad_request(format!(
                    "Unknown `panel` property `{other}`. Allowed: location, alignment, visibility, floating, height."
                )));
            }
        }
    }
    if stmts.is_empty() {
        return Err(bad_request("`panel` must specify at least one property."));
    }
    descriptions.push(format!("Primary panel -> {}", summary.join(", ")));
    Ok(format!(
        "var list = panels(); if (list.length === 0) {{ print(\"NO_PANEL\"); }} else {{ var p = list[0]; {} print(\"OK\"); }}",
        stmts.join(" ")
    ))
}

#[derive(Debug)]
struct LookSetOwn {
    dev: bool,
    steps: Vec<Step>,
    notify_codes: Vec<i32>,
}

impl Own for LookSetOwn {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        let mut applied = Vec::new();
        for step in &self.steps {
            let out = run_cmd(&step.bin, &step.args, ctx.deadline)
                .map_err(|e| failed(format!("Failed applying `{}`: {e}", step.label)))?;
            if !out.ok {
                return Err(failed(format!(
                    "Applying `{}` failed (exit {}): {}",
                    step.label,
                    out.code,
                    first_err(&out)
                )));
            }
            if step.label == "panel" && out.stdout.contains("NO_PANEL") {
                return Err(failed("No Plasma panel exists to modify."));
            }
            applied.push(step.label.clone());
        }
        let mut reloads = Vec::new();
        for &code in &self.notify_codes {
            reloads.push(json!({
                "type": code,
                "result": notify_global_settings(self.dev, code, ctx.deadline),
            }));
        }
        Ok(json!({
            "applied": applied,
            "live_reload": reloads,
        }))
    }
}

fn build_look_set(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let spec = call
        .args()
        .get("spec")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| bad_request("`spec` must be an object."))?;
    let plan = plan_look_steps(&spec, context.dev)?;
    Ok(Prepared::Read(OpRead::own_within(
        LookSetOwn {
            dev: context.dev,
            steps: plan.steps,
            notify_codes: plan.notify_codes,
        },
        KDE_LIMIT,
    )))
}

#[derive(Debug)]
struct SettingSetOwn {
    dev: bool,
    bin: PathBuf,
    file: String,
    groups: Vec<String>,
    key: String,
    value: Option<String>,
    typ: String,
    delete: bool,
    reload: bool,
}

impl Own for SettingSetOwn {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        let mut args = vec!["--file".to_string(), self.file.clone()];
        for g in &self.groups {
            args.push("--group".to_string());
            args.push(g.clone());
        }
        args.push("--key".to_string());
        args.push(self.key.clone());
        if self.delete {
            args.push("--delete".to_string());
            args.push("--notify".to_string());
        } else {
            args.push("--type".to_string());
            args.push(self.typ.clone());
            args.push("--notify".to_string());
            args.push("--".to_string());
            args.push(self.value.clone().unwrap_or_default());
        }
        let out = run_cmd(&self.bin, &args, ctx.deadline).map_err(failed)?;
        if !out.ok {
            return Err(failed(format!(
                "kwriteconfig6 failed (exit {}): {}",
                out.code,
                first_err(&out)
            )));
        }
        let live_reload = if self.reload {
            reload_for_setting(self.dev, &self.file, &self.groups, ctx.deadline)
        } else {
            json!({"status": "skipped"})
        };
        Ok(json!({
            "file": self.file,
            "groups": self.groups,
            "key": self.key,
            "after": self.value,
            "deleted": self.delete,
            "live_reload": live_reload,
        }))
    }
}

fn build_setting_set(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let file = call.text("file").unwrap_or_default().to_string();
    let groups: Vec<String> = call.texts("groups").into_iter().map(str::to_string).collect();
    let key = call.text("key").unwrap_or_default().to_string();
    let delete = call.flag("delete");
    let value = call.text("value").map(str::to_string);
    let typ = call.text("type").unwrap_or("string").to_string();
    let reload = call.given("reload").unwrap_or(true);

    if is_restricted_write(&file, &groups) {
        return Err(bad_request(
            "Writing `KDE Action Restrictions` in `kdeglobals` is not allowed through recmcp.",
        ));
    }
    match (delete, &value) {
        (true, Some(_)) => {
            return Err(bad_request("Pass either `delete: true` or `value`, not both."));
        }
        (false, None) => {
            return Err(bad_request("`value` is required unless `delete` is true."));
        }
        (false, Some(v)) => validate_setting_value(v, &typ)?,
        (true, None) => {}
    }
    let bin = resolve_bin("kwriteconfig6", context.dev)
        .ok_or_else(|| failed("kwriteconfig6 is not installed on this system."))?;
    Ok(Prepared::Read(OpRead::own_within(
        SettingSetOwn {
            dev: context.dev,
            bin,
            file,
            groups,
            key,
            value,
            typ,
            delete,
            reload,
        },
        KDE_LIMIT,
    )))
}

#[derive(Debug)]
struct DisplaySetOwn {
    bin: PathBuf,
    output: String,
    args: Vec<String>,
}

impl Own for DisplaySetOwn {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        let out = run_cmd(&self.bin, &self.args, ctx.deadline).map_err(failed)?;
        if !out.ok {
            return Err(failed(format!(
                "kscreen-doctor failed (exit {}): {}",
                out.code,
                first_err(&out)
            )));
        }
        Ok(json!({
            "output": self.output,
            "applied": self.args,
            "detail": out.stdout.trim(),
        }))
    }
}

fn build_display_set(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let output = call.text("output").unwrap_or_default().to_string();
    let mut args = Vec::new();
    if let Some(en) = call.given("enable") {
        args.push(format!("output.{output}.{}", if en { "enable" } else { "disable" }));
    }
    if let Some(mode) = call.text("mode") {
        args.push(format!("output.{output}.mode.{mode}"));
    }
    if let Some(scale) = call.args().get("scale").and_then(Value::as_f64) {
        args.push(format!("output.{output}.scale.{}", format_scale(scale)));
    }
    if let Some(rot) = call.text("rotation") {
        args.push(format!("output.{output}.rotation.{rot}"));
    }
    if args.is_empty() {
        return Err(bad_request(
            "Specify at least one of `enable`, `mode`, `scale`, or `rotation`.",
        ));
    }
    let bin = resolve_bin("kscreen-doctor", context.dev)
        .ok_or_else(|| failed("kscreen-doctor is not installed on this system."))?;
    Ok(Prepared::Read(OpRead::own_within(
        DisplaySetOwn { bin, output, args },
        KDE_LIMIT,
    )))
}

#[derive(Debug)]
struct PowerSetOwn {
    bin: PathBuf,
    profile: String,
}

impl Own for PowerSetOwn {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        let out = run_cmd(
            &self.bin,
            &["set".to_string(), self.profile.clone()],
            ctx.deadline,
        )
        .map_err(failed)?;
        if !out.ok {
            return Err(failed(format!(
                "powerprofilesctl set failed (exit {}): {}",
                out.code,
                first_err(&out)
            )));
        }
        Ok(json!({ "profile": self.profile }))
    }
}

fn build_power_set(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let profile = call.text("profile").unwrap_or_default().to_string();
    let bin = resolve_bin("powerprofilesctl", context.dev)
        .ok_or_else(|| failed("powerprofilesctl is not installed on this system."))?;
    Ok(Prepared::Read(OpRead::own_within(
        PowerSetOwn { bin, profile },
        KDE_LIMIT,
    )))
}

// ------------------------------------------------------------- color schemes

#[derive(Debug, Clone, Copy)]
struct Rgb(u8, u8, u8);

impl Rgb {
    fn parse(raw: &str, label: &str) -> Result<Rgb, Failure> {
        let hex = raw.strip_prefix('#').ok_or_else(|| {
            bad_request(format!("`{label}` must be a `#RRGGBB` hex color."))
        })?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad_request(format!(
                "`{label}` must be a 6-digit `#RRGGBB` hex color."
            )));
        }
        let r = u8::from_str_radix(&hex[0..2], 16).map_err(|_| bad_request(label))?;
        let g = u8::from_str_radix(&hex[2..4], 16).map_err(|_| bad_request(label))?;
        let b = u8::from_str_radix(&hex[4..6], 16).map_err(|_| bad_request(label))?;
        Ok(Rgb(r, g, b))
    }

    fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }

    fn kde(self) -> String {
        format!("{},{},{}", self.0, self.1, self.2)
    }

    fn is_dark(self) -> bool {
        (0.2126 * f64::from(self.0) + 0.7152 * f64::from(self.1) + 0.0722 * f64::from(self.2))
            / 255.0
            < 0.5
    }

    fn mix(self, other: Rgb, t: f64) -> Rgb {
        let ch = |a: u8, b: u8| -> u8 {
            (f64::from(a) * (1.0 - t) + f64::from(b) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Rgb(ch(self.0, other.0), ch(self.1, other.1), ch(self.2, other.2))
    }
}

#[derive(Debug, Clone, Copy)]
struct SchemePalette {
    surface: Rgb,
    surface_raised: Rgb,
    surface_sunken: Rgb,
    text: Rgb,
    text_muted: Rgb,
    accent: Rgb,
    highlight: Rgb,
    band: Rgb,
    on_band: Rgb,
    ok: Rgb,
    warn: Rgb,
    bad: Rgb,
}

impl SchemePalette {
    fn summary(&self) -> Value {
        json!({
            "surface": self.surface.hex(),
            "surface_raised": self.surface_raised.hex(),
            "surface_sunken": self.surface_sunken.hex(),
            "text": self.text.hex(),
            "text_muted": self.text_muted.hex(),
            "accent": self.accent.hex(),
            "highlight": self.highlight.hex(),
            "band": self.band.hex(),
            "on_band": self.on_band.hex(),
            "ok": self.ok.hex(),
            "warn": self.warn.hex(),
            "bad": self.bad.hex(),
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct StatusColors {
    accent: Rgb,
    highlight: Rgb,
    ok: Rgb,
    warn: Rgb,
    bad: Rgb,
}

/// Companion OS palettes matching `recipes/os-facts.rhai`.
fn os_palette(os_id: &str, dark: bool) -> SchemePalette {
    match (os_id, dark) {
        ("acornos", false) => SchemePalette {
            surface: Rgb(0xE6, 0xDF, 0xCF),
            surface_raised: Rgb(0xEF, 0xE9, 0xDB),
            surface_sunken: Rgb(0xD9, 0xD1, 0xBE),
            text: Rgb(0x24, 0x1A, 0x12),
            text_muted: Rgb(0x6B, 0x5D, 0x4F),
            accent: Rgb(0x64, 0x45, 0x32),
            highlight: Rgb(0x21, 0x44, 0x38),
            band: Rgb(0x64, 0x45, 0x32),
            on_band: Rgb(0xF2, 0xEE, 0xE4),
            ok: Rgb(0x2F, 0x6B, 0x3F),
            warn: Rgb(0x7F, 0x52, 0x00),
            bad: Rgb(0xB2, 0x2F, 0x27),
        },
        ("acornos", true) => SchemePalette {
            surface: Rgb(0x1F, 0x17, 0x11),
            surface_raised: Rgb(0x2B, 0x20, 0x19),
            surface_sunken: Rgb(0x15, 0x0F, 0x0A),
            text: Rgb(0xF2, 0xEE, 0xE4),
            text_muted: Rgb(0xA8, 0x98, 0x86),
            accent: Rgb(0xE4, 0xCB, 0xA6),
            highlight: Rgb(0xC7, 0xD9, 0xBA),
            band: Rgb(0x64, 0x45, 0x32),
            on_band: Rgb(0xF2, 0xEE, 0xE4),
            ok: Rgb(0xA9, 0xCF, 0x9A),
            warn: Rgb(0xF0, 0xB8, 0x66),
            bad: Rgb(0xF0, 0xA4, 0x97),
        },
        ("emberos", false) => SchemePalette {
            surface: Rgb(0xE6, 0xDB, 0xDA),
            surface_raised: Rgb(0xEF, 0xE6, 0xE5),
            surface_sunken: Rgb(0xD9, 0xCB, 0xC9),
            text: Rgb(0x24, 0x14, 0x16),
            text_muted: Rgb(0x6E, 0x55, 0x58),
            accent: Rgb(0x6D, 0x28, 0x2E),
            highlight: Rgb(0x21, 0x44, 0x38),
            band: Rgb(0x6D, 0x28, 0x2E),
            on_band: Rgb(0xF2, 0xEE, 0xE4),
            ok: Rgb(0x2F, 0x6B, 0x3F),
            warn: Rgb(0x7F, 0x52, 0x00),
            bad: Rgb(0xB2, 0x2F, 0x27),
        },
        ("emberos", true) => SchemePalette {
            surface: Rgb(0x1E, 0x13, 0x14),
            surface_raised: Rgb(0x2A, 0x1B, 0x1D),
            surface_sunken: Rgb(0x14, 0x0C, 0x0D),
            text: Rgb(0xF2, 0xEE, 0xE4),
            text_muted: Rgb(0xA8, 0x92, 0x94),
            accent: Rgb(0xE4, 0xC0, 0xBE),
            highlight: Rgb(0xC7, 0xD9, 0xBA),
            band: Rgb(0x6D, 0x28, 0x2E),
            on_band: Rgb(0xF2, 0xEE, 0xE4),
            ok: Rgb(0xA9, 0xCF, 0x9A),
            warn: Rgb(0xF0, 0xB8, 0x66),
            bad: Rgb(0xF0, 0xA4, 0x97),
        },
        ("levitateos", false) => SchemePalette {
            surface: Rgb(0xDD, 0xE2, 0xD2),
            surface_raised: Rgb(0xE8, 0xEC, 0xDF),
            surface_sunken: Rgb(0xCF, 0xD6, 0xC3),
            text: Rgb(0x14, 0x22, 0x1A),
            text_muted: Rgb(0x5C, 0x64, 0x59),
            accent: Rgb(0x21, 0x44, 0x38),
            highlight: Rgb(0x64, 0x45, 0x32),
            band: Rgb(0x21, 0x44, 0x38),
            on_band: Rgb(0xF2, 0xEE, 0xE4),
            ok: Rgb(0x2F, 0x6B, 0x3F),
            warn: Rgb(0x7F, 0x52, 0x00),
            bad: Rgb(0xB2, 0x2F, 0x27),
        },
        _ => SchemePalette {
            surface: Rgb(0x14, 0x22, 0x1A),
            surface_raised: Rgb(0x1D, 0x2D, 0x24),
            surface_sunken: Rgb(0x0D, 0x17, 0x11),
            text: Rgb(0xF2, 0xEE, 0xE4),
            text_muted: Rgb(0x9A, 0xA8, 0x9D),
            accent: Rgb(0xC7, 0xD9, 0xBA),
            highlight: Rgb(0xE4, 0xCB, 0xA6),
            band: Rgb(0x21, 0x44, 0x38),
            on_band: Rgb(0xF2, 0xEE, 0xE4),
            ok: Rgb(0xA9, 0xCF, 0x9A),
            warn: Rgb(0xF0, 0xB8, 0x66),
            bad: Rgb(0xF0, 0xA4, 0x97),
        },
    }
}

fn preset_meta(preset: &str) -> Result<(&'static str, bool, &'static str, &'static str), Failure> {
    match preset {
        "acornos-dark" => Ok(("acornos", true, "AcornOSDark", "AcornOS Dark")),
        "acornos-light" => Ok(("acornos", false, "AcornOSLight", "AcornOS Light")),
        "emberos-dark" => Ok(("emberos", true, "EmberOSDark", "EmberOS Dark")),
        "emberos-light" => Ok(("emberos", false, "EmberOSLight", "EmberOS Light")),
        "levitateos-dark" => Ok(("levitateos", true, "LevitateOSDark", "LevitateOS Dark")),
        "levitateos-light" => Ok(("levitateos", false, "LevitateOSLight", "LevitateOS Light")),
        _ => Err(bad_request(format!(
            "`preset` must be one of: {}.",
            COLOR_SCHEME_PRESETS.join(", ")
        ))),
    }
}

fn status_on(bg: Rgb, base: &SchemePalette, os_id: Option<&str>) -> StatusColors {
    if let Some(os) = os_id {
        let p = os_palette(os, bg.is_dark());
        return StatusColors {
            accent: p.accent,
            highlight: p.highlight,
            ok: p.ok,
            warn: p.warn,
            bad: p.bad,
        };
    }
    if bg.is_dark() {
        let accent = if base.accent.is_dark() {
            base.accent.mix(Rgb(242, 238, 228), 0.5)
        } else {
            base.accent
        };
        let highlight = if base.highlight.is_dark() {
            base.highlight.mix(Rgb(242, 238, 228), 0.5)
        } else {
            base.highlight
        };
        StatusColors {
            accent,
            highlight,
            ok: Rgb(169, 207, 154),
            warn: Rgb(240, 184, 102),
            bad: Rgb(240, 164, 151),
        }
    } else {
        let accent = if !base.accent.is_dark() {
            base.accent.mix(Rgb(20, 24, 22), 0.4)
        } else {
            base.accent
        };
        let highlight = if !base.highlight.is_dark() {
            base.highlight.mix(Rgb(20, 24, 22), 0.4)
        } else {
            base.highlight
        };
        StatusColors {
            accent,
            highlight,
            ok: Rgb(47, 107, 63),
            warn: Rgb(127, 82, 0),
            bad: Rgb(178, 47, 39),
        }
    }
}

fn kde_group(
    name: &str,
    bg: Rgb,
    alt: Rgb,
    fg: Rgb,
    inactive: Rgb,
    status: StatusColors,
) -> String {
    format!(
        "[{name}]\n\
         BackgroundAlternate={}\n\
         BackgroundNormal={}\n\
         DecorationFocus={}\n\
         DecorationHover={}\n\
         ForegroundActive={}\n\
         ForegroundInactive={}\n\
         ForegroundLink={}\n\
         ForegroundNegative={}\n\
         ForegroundNeutral={}\n\
         ForegroundNormal={}\n\
         ForegroundPositive={}\n\
         ForegroundVisited={}\n\n",
        alt.kde(),
        bg.kde(),
        status.accent.kde(),
        status.accent.kde(),
        status.accent.kde(),
        inactive.kde(),
        status.accent.kde(),
        status.bad.kde(),
        status.warn.kde(),
        fg.kde(),
        status.ok.kde(),
        status.highlight.kde(),
    )
}

/// Render a full KDE Plasma 6 `.colors` file matching `recipes/look.rhai::kde_colour_scheme`.
fn render_kde_color_scheme(id: &str, name: &str, p: &SchemePalette, os_id: Option<&str>) -> String {
    let base_s = StatusColors {
        accent: p.accent,
        highlight: p.highlight,
        ok: p.ok,
        warn: p.warn,
        bad: p.bad,
    };
    let s_raw = status_on(p.accent, p, os_id);
    let s = StatusColors {
        accent: p.surface,
        highlight: p.surface,
        ok: s_raw.ok,
        warn: s_raw.warn,
        bad: s_raw.bad,
    };
    let b = status_on(p.band, p, os_id);
    let mut t = String::new();
    t.push_str(
        "[ColorEffects:Disabled]\n\
         Color=56,56,56\n\
         ColorAmount=0\n\
         ColorEffect=0\n\
         ContrastAmount=0.65\n\
         ContrastEffect=1\n\
         IntensityAmount=0.1\n\
         IntensityEffect=2\n\n\
         [ColorEffects:Inactive]\n\
         ChangeSelectionColor=true\n\
         Color=112,111,110\n\
         ColorAmount=0.025\n\
         ColorEffect=2\n\
         ContrastAmount=0.1\n\
         ContrastEffect=2\n\
         Enable=false\n\
         IntensityAmount=0\n\
         IntensityEffect=0\n\n",
    );
    t.push_str(&kde_group(
        "Colors:Button",
        p.surface_raised,
        p.surface_raised.mix(p.accent, 0.25),
        p.text,
        p.text_muted,
        base_s,
    ));
    t.push_str(&kde_group(
        "Colors:Complementary",
        p.band,
        p.band.mix(p.on_band, 0.1),
        p.on_band,
        p.on_band.mix(p.band, 0.35),
        b,
    ));
    t.push_str(&kde_group(
        "Colors:Header",
        p.band,
        p.band.mix(p.on_band, 0.1),
        p.on_band,
        p.on_band.mix(p.band, 0.35),
        b,
    ));
    t.push_str(&kde_group(
        "Colors:Header][Inactive",
        p.surface,
        p.surface_sunken,
        p.text,
        p.text_muted,
        base_s,
    ));
    t.push_str(&kde_group(
        "Colors:Selection",
        p.accent,
        p.accent.mix(p.surface, 0.5),
        p.surface,
        p.surface.mix(p.accent, 0.3),
        s,
    ));
    t.push_str(&kde_group(
        "Colors:Tooltip",
        p.surface_raised,
        p.surface,
        p.text,
        p.text_muted,
        base_s,
    ));
    t.push_str(&kde_group(
        "Colors:View",
        p.surface_raised,
        p.surface_sunken,
        p.text,
        p.text_muted,
        base_s,
    ));
    t.push_str(&kde_group(
        "Colors:Window",
        p.surface,
        p.surface_sunken,
        p.text,
        p.text_muted,
        base_s,
    ));
    t.push_str(&format!(
        "[WM]\n\
         activeBackground={}\n\
         activeBlend={}\n\
         activeForeground={}\n\
         inactiveBackground={}\n\
         inactiveBlend={}\n\
         inactiveForeground={}\n\n\
         [General]\n\
         ColorScheme={id}\n\
         Name={name}\n\
         shadeSortColumn=true\n\n\
         [KDE]\n\
         contrast=4\n",
        p.band.kde(),
        p.band.kde(),
        p.on_band.kde(),
        p.surface_sunken.kde(),
        p.surface_sunken.kde(),
        p.text_muted.kde(),
    ));
    t
}

fn validate_scheme_id(id: &str) -> Result<(), Failure> {
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return Err(bad_request("`id` must not be empty."));
    };
    if id.len() > 64
        || !first.is_ascii_alphanumeric()
        || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(bad_request(
            "`id` must start with a letter or digit and contain only ASCII letters, digits, `_`, or `-` (max 64 chars).",
        ));
    }
    Ok(())
}

fn validate_scheme_name(name: &str) -> Result<(), Failure> {
    if name.is_empty()
        || name.len() > 80
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '[' | ']' | '='))
    {
        return Err(bad_request(
            "`name` must be 1-80 plain characters without control characters, `[`, `]`, or `=`.",
        ));
    }
    Ok(())
}

/// Validated color scheme plan returned before user confirmation.
pub(crate) struct ColorSchemePlan {
    pub(crate) preset: Option<String>,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) exists: bool,
    pub(crate) apply: bool,
    pub(crate) summary: Value,
    pub(crate) contents: String,
}

/// Validate a `kde_color_scheme_save` specification and render the `.colors` file.
pub(crate) fn plan_color_scheme(
    spec: &Map<String, Value>,
    dev: bool,
) -> Result<ColorSchemePlan, Failure> {
    let preset = match spec.get("preset").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| bad_request("`preset` must be text."))?;
            Some(s.to_string())
        }
    };
    let meta = match preset.as_deref() {
        Some(p) => Some(preset_meta(p)?),
        None => None,
    };

    let id = match spec.get("id").filter(|v| !v.is_null()) {
        Some(v) => v
            .as_str()
            .ok_or_else(|| bad_request("`id` must be text."))?
            .to_string(),
        None => match meta {
            Some((_, _, default_id, _)) => default_id.to_string(),
            None => {
                return Err(bad_request(
                    "`id` is required when `preset` is not specified.",
                ));
            }
        },
    };
    validate_scheme_id(&id)?;

    let name = match spec.get("name").filter(|v| !v.is_null()) {
        Some(v) => v
            .as_str()
            .ok_or_else(|| bad_request("`name` must be text."))?
            .to_string(),
        None => match meta {
            Some((_, _, _, default_name)) => default_name.to_string(),
            None => id.clone(),
        },
    };
    validate_scheme_name(&name)?;

    let apply = match spec.get("apply") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad_request("`apply` must be true or false.")),
    };
    if apply && resolve_bin("plasma-apply-colorscheme", dev).is_none() {
        return Err(failed(
            "`plasma-apply-colorscheme` is not installed on this system, so the color scheme cannot be applied (pass `apply: false` to only save the file).",
        ));
    }

    let overrides = match spec.get("palette").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => {
            let map = v
                .as_object()
                .ok_or_else(|| bad_request("`palette` must be an object of `#RRGGBB` colors."))?;
            for k in map.keys() {
                if !PALETTE_KEYS.contains(&k.as_str()) {
                    return Err(bad_request(format!(
                        "Unknown palette color `{k}`. Allowed: {}.",
                        PALETTE_KEYS.join(", ")
                    )));
                }
            }
            Some(map)
        }
    };

    let parse_role = |map: &Map<String, Value>, key: &str| -> Result<Option<Rgb>, Failure> {
        match map.get(key).filter(|v| !v.is_null()) {
            None => Ok(None),
            Some(v) => {
                let s = v
                    .as_str()
                    .ok_or_else(|| bad_request(format!("`palette.{key}` must be a `#RRGGBB` string.")))?;
                Ok(Some(Rgb::parse(s, &format!("palette.{key}"))?))
            }
        }
    };

    let (palette, os_id) = match meta {
        Some((os_id, dark, _, _)) => {
            let mut p = os_palette(os_id, dark);
            if let Some(map) = overrides {
                if let Some(c) = parse_role(map, "surface")? {
                    p.surface = c;
                }
                if let Some(c) = parse_role(map, "surface_raised")? {
                    p.surface_raised = c;
                }
                if let Some(c) = parse_role(map, "surface_sunken")? {
                    p.surface_sunken = c;
                }
                if let Some(c) = parse_role(map, "text")? {
                    p.text = c;
                }
                if let Some(c) = parse_role(map, "text_muted")? {
                    p.text_muted = c;
                }
                if let Some(c) = parse_role(map, "accent")? {
                    p.accent = c;
                }
                if let Some(c) = parse_role(map, "highlight")? {
                    p.highlight = c;
                }
                if let Some(c) = parse_role(map, "band")? {
                    p.band = c;
                }
                if let Some(c) = parse_role(map, "on_band")? {
                    p.on_band = c;
                }
                if let Some(c) = parse_role(map, "ok")? {
                    p.ok = c;
                }
                if let Some(c) = parse_role(map, "warn")? {
                    p.warn = c;
                }
                if let Some(c) = parse_role(map, "bad")? {
                    p.bad = c;
                }
            }
            (p, Some(os_id))
        }
        None => {
            let map = overrides.ok_or_else(|| {
                bad_request("Provide either `preset` or a `palette` with at least `surface`, `text`, and `accent`.")
            })?;
            let surface = parse_role(map, "surface")?.ok_or_else(|| {
                bad_request("`palette.surface` is required when `preset` is not specified.")
            })?;
            let text = parse_role(map, "text")?.ok_or_else(|| {
                bad_request("`palette.text` is required when `preset` is not specified.")
            })?;
            let accent = parse_role(map, "accent")?.ok_or_else(|| {
                bad_request("`palette.accent` is required when `preset` is not specified.")
            })?;
            let dark = surface.is_dark();
            let surface_raised = parse_role(map, "surface_raised")?.unwrap_or_else(|| {
                if dark {
                    surface.mix(text, 0.06)
                } else {
                    surface.mix(Rgb(255, 255, 255), 0.35)
                }
            });
            let surface_sunken = parse_role(map, "surface_sunken")?.unwrap_or_else(|| {
                if dark {
                    surface.mix(Rgb(0, 0, 0), 0.35)
                } else {
                    surface.mix(text, 0.07)
                }
            });
            let text_muted = parse_role(map, "text_muted")?.unwrap_or_else(|| text.mix(surface, 0.35));
            let highlight = parse_role(map, "highlight")?.unwrap_or(accent);
            let band = parse_role(map, "band")?.unwrap_or_else(|| {
                if dark {
                    surface.mix(accent, 0.25)
                } else {
                    accent
                }
            });
            let on_band = parse_role(map, "on_band")?.unwrap_or_else(|| {
                if band.is_dark() {
                    Rgb(242, 238, 228)
                } else {
                    Rgb(20, 24, 22)
                }
            });
            let ok = parse_role(map, "ok")?.unwrap_or(if dark {
                Rgb(169, 207, 154)
            } else {
                Rgb(47, 107, 63)
            });
            let warn = parse_role(map, "warn")?.unwrap_or(if dark {
                Rgb(240, 184, 102)
            } else {
                Rgb(127, 82, 0)
            });
            let bad = parse_role(map, "bad")?.unwrap_or(if dark {
                Rgb(240, 164, 151)
            } else {
                Rgb(178, 47, 39)
            });
            (
                SchemePalette {
                    surface,
                    surface_raised,
                    surface_sunken,
                    text,
                    text_muted,
                    accent,
                    highlight,
                    band,
                    on_band,
                    ok,
                    warn,
                    bad,
                },
                None,
            )
        }
    };

    let data = data_dir()
        .ok_or_else(|| failed("Cannot determine user data directory (neither XDG_DATA_HOME nor HOME is set)."))?;
    let path = data.join("color-schemes").join(format!("{id}.colors"));
    let exists = match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(bad_request(format!(
                    "Refusing to overwrite symlink `{}`.",
                    path.display()
                )));
            }
            if !meta.file_type().is_file() {
                return Err(bad_request(format!(
                    "Target `{}` exists and is not a regular file.",
                    path.display()
                )));
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(failed(format!(
                "Could not inspect `{}`: {e}",
                path.display()
            )));
        }
    };

    let summary = palette.summary();
    let contents = render_kde_color_scheme(&id, &name, &palette, os_id);
    Ok(ColorSchemePlan {
        preset,
        id,
        name,
        path,
        exists,
        apply,
        summary,
        contents,
    })
}

#[derive(Debug)]
struct ColorSchemeSaveOwn {
    dev: bool,
    preset: Option<String>,
    id: String,
    name: String,
    path: PathBuf,
    apply: bool,
    summary: Value,
    contents: String,
}

impl Own for ColorSchemeSaveOwn {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| failed("Invalid color scheme destination path."))?;
        fs::create_dir_all(dir).map_err(|e| {
            failed(format!(
                "Could not create `{}`: {e}",
                dir.display()
            ))
        })?;
        // Re-check right before writing so a symlink cannot be followed.
        if let Ok(meta) = fs::symlink_metadata(&self.path) {
            if meta.file_type().is_symlink() {
                return Err(bad_request(format!(
                    "Refusing to overwrite symlink `{}`.",
                    self.path.display()
                )));
            }
        }
        let tmp_path = dir.join(format!(".recmcp-{}.tmp", std::process::id()));
        if let Err(e) = fs::write(&tmp_path, self.contents.as_bytes()) {
            let _ = fs::remove_file(&tmp_path);
            return Err(failed(format!(
                "Could not write temporary color scheme file: {e}"
            )));
        }
        if let Err(e) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(failed(format!(
                "Could not save `{}`: {e}",
                self.path.display()
            )));
        }

        if self.apply {
            let bin = resolve_bin("plasma-apply-colorscheme", self.dev).ok_or_else(|| {
                failed("`plasma-apply-colorscheme` is not installed on this system.")
            })?;
            let out = run_cmd(&bin, std::slice::from_ref(&self.id), ctx.deadline).map_err(failed)?;
            if !out.ok {
                return Err(failed(format!(
                    "Color scheme saved to `{}`, but `plasma-apply-colorscheme {}` failed (exit {}): {}",
                    self.path.display(),
                    self.id,
                    out.code,
                    first_err(&out)
                )));
            }
        }

        Ok(json!({
            "id": self.id,
            "name": self.name,
            "path": self.path.to_string_lossy(),
            "applied": self.apply,
            "preset": self.preset,
            "palette": self.summary,
        }))
    }
}

fn build_color_scheme_save(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let spec = call
        .args()
        .get("spec")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| bad_request("`spec` must be an object."))?;
    let plan = plan_color_scheme(&spec, context.dev)?;
    Ok(Prepared::Read(OpRead::own_within(
        ColorSchemeSaveOwn {
            dev: context.dev,
            preset: plan.preset,
            id: plan.id,
            name: plan.name,
            path: plan.path,
            apply: plan.apply,
            summary: plan.summary,
            contents: plan.contents,
        },
        KDE_LIMIT,
    )))
}

// --------------------------------------------------- safe images & atomic io

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const WALLPAPER_MAX_BYTES: u64 = 50 * 1024 * 1024;
const WALLPAPER_SVG_MAX_BYTES: usize = 512 * 1024;
const ICON_MAX_BYTES: u64 = 2 * 1024 * 1024;
const ICON_SVG_MAX_BYTES: usize = 128 * 1024;

/// Reject scripts, active elements, external URLs, and inline event handlers
/// from user- or agent-supplied SVG documents.
fn validate_safe_svg(raw: &str, max_bytes: usize, label: &str) -> Result<(), Failure> {
    if raw.is_empty() || raw.len() > max_bytes || raw.contains('\0') {
        return Err(bad_request(format!(
            "`{label}` must be non-empty UTF-8 SVG (max {} KiB, no NUL bytes).",
            max_bytes / 1024
        )));
    }
    let mut rest = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                return Err(bad_request(format!("`{label}` has an unclosed XML declaration.")));
            };
            rest = &after[end + 2..];
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return Err(bad_request(format!("`{label}` has an unclosed XML comment.")));
            };
            rest = &after[end + 3..];
        } else {
            break;
        }
    }
    let head_ok = rest.len() >= 4
        && rest.as_bytes()[..4].eq_ignore_ascii_case(b"<svg")
        && rest
            .as_bytes()
            .get(4)
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(*b, b'>' | b'/'));
    if !head_ok {
        return Err(bad_request(format!(
            "`{label}` must be an SVG document starting with `<svg`."
        )));
    }
    let lower = raw.to_ascii_lowercase();
    let scrubbed = lower
        .replace("xmlns=\"http://www.w3.org/2000/svg\"", "")
        .replace("xmlns='http://www.w3.org/2000/svg'", "")
        .replace("xmlns:xlink=\"http://www.w3.org/1999/xlink\"", "")
        .replace("xmlns:xlink='http://www.w3.org/1999/xlink'", "");
    for forbidden in [
        "<script",
        "</script",
        "<foreignobject",
        "<iframe",
        "<embed",
        "<object",
        "javascript:",
        "vbscript:",
        "data:text/html",
        "http://",
        "https://",
    ] {
        if scrubbed.contains(forbidden) {
            return Err(bad_request(format!(
                "`{label}` contains disallowed SVG content (`{forbidden}`)."
            )));
        }
    }
    // Check inside tags for inline event handler attributes (`on<letters>=`).
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'>' {
                if (bytes[i].is_ascii_whitespace() || bytes[i] == b'/')
                    && bytes.get(i + 1..i + 3) == Some(b"on")
                {
                    let mut j = i + 3;
                    while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                        j += 1;
                    }
                    let has_letters = j > i + 3;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if has_letters && bytes.get(j) == Some(&b'=') {
                        return Err(bad_request(format!(
                            "`{label}` contains disallowed inline SVG event handler attribute."
                        )));
                    }
                }
                i += 1;
            }
        }
        i += 1;
    }
    Ok(())
}

/// Validate an image file path, read it with a size bound, and sniff its format.
fn read_and_sniff_image(
    path: &Path,
    max_bytes: u64,
    allow_bitmap_formats: bool,
    label: &str,
) -> Result<(&'static str, Vec<u8>), Failure> {
    let raw = path.to_string_lossy();
    if !path.is_absolute()
        || raw.len() > 1024
        || raw.chars().any(char::is_control)
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(bad_request(format!(
            "`{label}` must be a clean absolute path without `..` or control characters."
        )));
    }
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| bad_request(format!("Could not open `{}`: {e}.", path.display())))?;
    let meta = file
        .metadata()
        .map_err(|e| bad_request(format!("Could not stat `{}`: {e}.", path.display())))?;
    if !meta.is_file() {
        return Err(bad_request(format!(
            "`{}` must be a regular file.",
            path.display()
        )));
    }
    if meta.len() == 0 || meta.len() > max_bytes {
        return Err(bad_request(format!(
            "`{}` must be between 1 byte and {} MiB.",
            path.display(),
            max_bytes / (1024 * 1024)
        )));
    }
    let mut bytes = Vec::with_capacity(meta.len().min(64 * 1024) as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| bad_request(format!("Could not read `{}`: {e}.", path.display())))?;
    if bytes.is_empty() || bytes.len() as u64 > max_bytes {
        return Err(bad_request(format!(
            "`{}` exceeds the {} MiB limit.",
            path.display(),
            max_bytes / (1024 * 1024)
        )));
    }

    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok(("png", bytes));
    }
    if allow_bitmap_formats {
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Ok(("jpg", bytes));
        }
        if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            return Ok(("webp", bytes));
        }
        if bytes.len() >= 12
            && (&bytes[4..12] == b"ftypavif" || &bytes[4..12] == b"ftypavis")
        {
            return Ok(("avif", bytes));
        }
    }
    let svg_cap = if allow_bitmap_formats {
        WALLPAPER_SVG_MAX_BYTES
    } else {
        ICON_SVG_MAX_BYTES
    };
    if let Ok(text) = std::str::from_utf8(&bytes) {
        if validate_safe_svg(text, svg_cap, label).is_ok() {
            return Ok(("svg", bytes));
        }
    }
    let allowed = if allow_bitmap_formats {
        "PNG, JPEG, WebP, AVIF, or safe SVG"
    } else {
        "PNG or safe SVG"
    };
    Err(bad_request(format!(
        "`{}` is not a supported {allowed} image.",
        path.display()
    )))
}

fn check_dest_no_symlink(dest: &Path) -> Result<bool, Failure> {
    match fs::symlink_metadata(dest) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(bad_request(format!(
                    "Refusing to overwrite symlink `{}`.",
                    dest.display()
                )));
            }
            if !meta.file_type().is_file() {
                return Err(bad_request(format!(
                    "Target `{}` exists and is not a regular file.",
                    dest.display()
                )));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failed(format!("Could not inspect `{}`: {e}", dest.display()))),
    }
}

fn check_dir_no_symlink(dir: &Path) -> Result<bool, Failure> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(bad_request(format!(
                    "Refusing to write inside symlink directory `{}`.",
                    dir.display()
                )));
            }
            if !meta.file_type().is_dir() {
                return Err(bad_request(format!(
                    "Target `{}` exists and is not a directory.",
                    dir.display()
                )));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failed(format!("Could not inspect `{}`: {e}", dir.display()))),
    }
}

fn write_atomic_no_symlink(dest: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let dir = dest
        .parent()
        .ok_or_else(|| failed("Invalid destination path."))?;
    check_dir_no_symlink(dir)?;
    fs::create_dir_all(dir)
        .map_err(|e| failed(format!("Could not create `{}`: {e}", dir.display())))?;
    check_dest_no_symlink(dest)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".recmcp-{}-{seq}.tmp", std::process::id()));
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(failed(format!(
            "Could not write temporary file for `{}`: {e}",
            dest.display()
        )));
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(failed(format!(
            "Could not move temporary file into `{}`: {e}",
            dest.display()
        )));
    }
    Ok(())
}

// ------------------------------------------------------------- wallpaper save

pub(crate) struct WallpaperPlan {
    pub(crate) id: String,
    pub(crate) source_path: Option<PathBuf>,
    pub(crate) path: PathBuf,
    pub(crate) format: &'static str,
    pub(crate) bytes: Vec<u8>,
    pub(crate) exists: bool,
    pub(crate) same_file: bool,
    pub(crate) move_source: bool,
    pub(crate) apply: bool,
    pub(crate) fill_mode: Option<String>,
}

fn derive_id_from_path(path: &Path) -> Result<String, Failure> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['-', '_']);
    if trimmed.is_empty() {
        return Err(bad_request(
            "Could not derive a wallpaper `id` from `source_path`; specify `id` explicitly.",
        ));
    }
    let id: String = trimmed.chars().take(64).collect();
    validate_scheme_id(&id)?;
    Ok(id)
}

pub(crate) fn plan_wallpaper_save(
    spec: &Map<String, Value>,
    dev: bool,
) -> Result<WallpaperPlan, Failure> {
    let source_path_opt = spec
        .get("source_path")
        .filter(|v| !v.is_null())
        .map(|v| {
            v.as_str()
                .ok_or_else(|| bad_request("`source_path` must be text."))
                .map(PathBuf::from)
        })
        .transpose()?;
    let svg_opt = spec
        .get("svg")
        .filter(|v| !v.is_null())
        .map(|v| {
            v.as_str()
                .ok_or_else(|| bad_request("`svg` must be text."))
                .map(str::to_string)
        })
        .transpose()?;

    if source_path_opt.is_some() == svg_opt.is_some() {
        return Err(bad_request(
            "Provide exactly one of `source_path` or `svg`.",
        ));
    }
    let move_source = match spec.get("move_source") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad_request("`move_source` must be true or false.")),
    };
    if move_source && svg_opt.is_some() {
        return Err(bad_request("`move_source` only applies when using `source_path`."));
    }
    let apply = match spec.get("apply") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad_request("`apply` must be true or false.")),
    };
    let fill_mode = match spec.get("fill_mode").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| bad_request("`fill_mode` must be text."))?;
            if !WALLPAPER_FILL_MODES.contains(&s) {
                return Err(bad_request(format!(
                    "`fill_mode` must be one of: {}.",
                    WALLPAPER_FILL_MODES.join(", ")
                )));
            }
            Some(s.to_string())
        }
    };
    if fill_mode.is_some() && !apply {
        return Err(bad_request("`fill_mode` requires `apply: true`."));
    }
    if apply && resolve_bin("plasma-apply-wallpaperimage", dev).is_none() {
        return Err(failed(
            "`plasma-apply-wallpaperimage` is not installed on this system (pass `apply: false` to only save the wallpaper).",
        ));
    }

    let (format, bytes, id) = if let Some(ref src) = source_path_opt {
        let (fmt, data) = read_and_sniff_image(src, WALLPAPER_MAX_BYTES, true, "source_path")?;
        let id = match spec.get("id").filter(|v| !v.is_null()) {
            Some(v) => {
                let s = v.as_str().ok_or_else(|| bad_request("`id` must be text."))?;
                validate_scheme_id(s)?;
                s.to_string()
            }
            None => derive_id_from_path(src)?,
        };
        (fmt, data, id)
    } else {
        let svg = svg_opt.as_deref().unwrap_or_default();
        let id = spec
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request("`id` is required when saving an inline `svg` wallpaper."))?;
        validate_scheme_id(id)?;
        validate_safe_svg(svg, WALLPAPER_SVG_MAX_BYTES, "svg")?;
        ("svg", svg.as_bytes().to_vec(), id.to_string())
    };

    let data = data_dir().ok_or_else(|| {
        failed("Cannot determine user data directory (neither XDG_DATA_HOME nor HOME is set).")
    })?;
    let wp_dir = data.join("wallpapers");
    check_dir_no_symlink(&wp_dir)?;
    let dest = wp_dir.join(format!("{id}.{format}"));
    let exists = check_dest_no_symlink(&dest)?;
    let same_file = match (&source_path_opt, exists) {
        (Some(src), true) => match (fs::canonicalize(src), fs::canonicalize(&dest)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        },
        _ => false,
    };

    Ok(WallpaperPlan {
        id,
        source_path: source_path_opt,
        path: dest,
        format,
        bytes,
        exists,
        same_file,
        move_source,
        apply,
        fill_mode,
    })
}

#[derive(Debug)]
struct WallpaperSaveOwn {
    dev: bool,
    id: String,
    source_path: Option<PathBuf>,
    path: PathBuf,
    format: &'static str,
    bytes: Vec<u8>,
    same_file: bool,
    move_source: bool,
    apply: bool,
    fill_mode: Option<String>,
}

impl Own for WallpaperSaveOwn {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        let byte_len = self.bytes.len();
        if !self.same_file {
            write_atomic_no_symlink(&self.path, &self.bytes)?;
        }
        let mut source_removed = false;
        let mut source_remove_error: Option<String> = None;
        if self.move_source && !self.same_file {
            if let Some(ref src) = self.source_path {
                match fs::remove_file(src) {
                    Ok(()) => source_removed = true,
                    Err(e) => source_remove_error = Some(e.to_string()),
                }
            }
        }
        if self.apply {
            let bin = resolve_bin("plasma-apply-wallpaperimage", self.dev).ok_or_else(|| {
                failed("`plasma-apply-wallpaperimage` is not installed on this system.")
            })?;
            let mut argv = Vec::new();
            if let Some(ref mode) = self.fill_mode {
                argv.push("--fill-mode".to_string());
                argv.push(mode.clone());
            }
            argv.push(self.path.to_string_lossy().into_owned());
            let out = run_cmd(&bin, &argv, ctx.deadline).map_err(failed)?;
            if !out.ok {
                return Err(failed(format!(
                    "Wallpaper saved to `{}`, but `plasma-apply-wallpaperimage` failed (exit {}): {}",
                    self.path.display(),
                    out.code,
                    first_err(&out)
                )));
            }
        }
        let mut out = json!({
            "id": self.id,
            "path": self.path.to_string_lossy(),
            "format": self.format,
            "bytes": byte_len,
            "moved": self.move_source && !self.same_file,
            "source_removed": source_removed,
            "applied": self.apply,
            "fill_mode": self.fill_mode,
        });
        if let Some(err) = source_remove_error {
            out["source_remove_error"] = json!(err);
        }
        Ok(out)
    }
}

fn build_wallpaper_save(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let spec = call
        .args()
        .get("spec")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| bad_request("`spec` must be an object."))?;
    let plan = plan_wallpaper_save(&spec, context.dev)?;
    Ok(Prepared::Read(OpRead::own_within(
        WallpaperSaveOwn {
            dev: context.dev,
            id: plan.id,
            source_path: plan.source_path,
            path: plan.path,
            format: plan.format,
            bytes: plan.bytes,
            same_file: plan.same_file,
            move_source: plan.move_source,
            apply: plan.apply,
            fill_mode: plan.fill_mode,
        },
        KDE_LIMIT,
    )))
}

// ------------------------------------------------------------ icon theme save

#[derive(Debug, Clone)]
pub(crate) struct IconEntryPlan {
    pub(crate) category: String,
    pub(crate) name: String,
    pub(crate) dir_rel: String,
    pub(crate) rel_path: String,
    pub(crate) dest: PathBuf,
    pub(crate) bytes: Vec<u8>,
}

pub(crate) struct IconThemePlan {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) comment: String,
    pub(crate) inherits: Vec<String>,
    pub(crate) theme_dir: PathBuf,
    pub(crate) exists: bool,
    pub(crate) icons: Vec<IconEntryPlan>,
    pub(crate) apply: bool,
}

fn validate_icon_name(name: &str) -> Result<(), Failure> {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Err(bad_request("Icon `name` must not be empty."));
    };
    if name.len() > 128
        || name.contains("..")
        || !first.is_ascii_alphanumeric()
        || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(bad_request(
            "Icon `name` must start with a letter or digit and contain only ASCII letters, digits, `.`, `_`, or `-` (no `..`, max 128 chars).",
        ));
    }
    Ok(())
}

fn icon_context(category: &str) -> &'static str {
    match category {
        "apps" => "Applications",
        "places" => "Places",
        "actions" => "Actions",
        "status" => "Status",
        "devices" => "Devices",
        "mimetypes" => "MimeTypes",
        "categories" => "Categories",
        "emblems" => "Emblems",
        _ => "Applications",
    }
}

pub(crate) fn plan_icon_theme_save(
    spec: &Map<String, Value>,
    dev: bool,
) -> Result<IconThemePlan, Failure> {
    let id = spec
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_request("`id` is required."))?;
    validate_scheme_id(id)?;

    let name = match spec.get("name").filter(|v| !v.is_null()) {
        Some(v) => v
            .as_str()
            .ok_or_else(|| bad_request("`name` must be text."))?
            .to_string(),
        None => id.to_string(),
    };
    validate_scheme_name(&name)?;

    let comment = match spec.get("comment").filter(|v| !v.is_null()) {
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| bad_request("`comment` must be text."))?;
            if s.is_empty()
                || s.len() > 160
                || s.chars()
                    .any(|c| c.is_control() || matches!(c, '[' | ']' | '='))
            {
                return Err(bad_request(
                    "`comment` must be 1-160 plain characters without control characters, `[`, `]`, or `=`.",
                ));
            }
            s.to_string()
        }
        None => "Custom KDE icon theme".to_string(),
    };

    let inherits = match spec.get("inherits").filter(|v| !v.is_null()) {
        None => vec![
            "breeze-dark".to_string(),
            "breeze".to_string(),
            "hicolor".to_string(),
        ],
        Some(v) => {
            let arr = v
                .as_array()
                .ok_or_else(|| bad_request("`inherits` must be an array of 1 to 4 theme ids."))?;
            if arr.is_empty() || arr.len() > 4 {
                return Err(bad_request("`inherits` must contain 1 to 4 theme ids."));
            }
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| bad_request("`inherits` entries must be strings."))?;
                validate_theme_id(s, "inherits")?;
                if s == id {
                    return Err(bad_request(format!(
                        "`inherits` must not include the theme itself (`{id}`)."
                    )));
                }
                if !out.iter().any(|x| x == s) {
                    out.push(s.to_string());
                }
            }
            out
        }
    };

    let apply = match spec.get("apply") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad_request("`apply` must be true or false.")),
    };
    if apply && resolve_bin("kwriteconfig6", dev).is_none() {
        return Err(failed(
            "`kwriteconfig6` is not installed on this system (pass `apply: false` to only save the icon theme).",
        ));
    }

    let icons_arr = spec
        .get("icons")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_request("`icons` is required (array of 1 to 64 icon definitions)."))?;
    if icons_arr.is_empty() || icons_arr.len() > 64 {
        return Err(bad_request("`icons` must contain 1 to 64 icon definitions."));
    }

    let data = data_dir().ok_or_else(|| {
        failed("Cannot determine user data directory (neither XDG_DATA_HOME nor HOME is set).")
    })?;
    let icons_root = data.join("icons");
    check_dir_no_symlink(&icons_root)?;
    let theme_dir = icons_root.join(id);
    let exists = check_dir_no_symlink(&theme_dir)?;
    check_dest_no_symlink(&theme_dir.join("index.theme"))?;

    let mut seen = BTreeSet::new();
    let mut icons = Vec::with_capacity(icons_arr.len());
    for (idx, item) in icons_arr.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| bad_request(format!("`icons[{idx}]` must be an object.")))?;
        for k in obj.keys() {
            if !matches!(k.as_str(), "category" | "name" | "svg" | "source_path") {
                return Err(bad_request(format!(
                    "Unknown property `{k}` in `icons[{idx}]`. Allowed: category, name, svg, source_path."
                )));
            }
        }
        let category = obj
            .get("category")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request(format!("`icons[{idx}].category` is required.")))?;
        if !ICON_CATEGORIES.contains(&category) {
            return Err(bad_request(format!(
                "`icons[{idx}].category` must be one of: {}.",
                ICON_CATEGORIES.join(", ")
            )));
        }
        let icon_name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request(format!("`icons[{idx}].name` is required.")))?;
        validate_icon_name(icon_name)?;
        if !seen.insert((category.to_string(), icon_name.to_string())) {
            return Err(bad_request(format!(
                "Duplicate icon `{category}/{icon_name}` in `icons`."
            )));
        }

        let svg_opt = obj.get("svg").filter(|v| !v.is_null());
        let src_opt = obj.get("source_path").filter(|v| !v.is_null());
        if svg_opt.is_some() == src_opt.is_some() {
            return Err(bad_request(format!(
                "`icons[{idx}]` must provide exactly one of `svg` or `source_path`."
            )));
        }

        let (fmt, bytes) = if let Some(v) = svg_opt {
            let s = v
                .as_str()
                .ok_or_else(|| bad_request(format!("`icons[{idx}].svg` must be text.")))?;
            validate_safe_svg(s, ICON_SVG_MAX_BYTES, &format!("icons[{idx}].svg"))?;
            ("svg", s.as_bytes().to_vec())
        } else {
            let p = src_opt
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request(format!("`icons[{idx}].source_path` must be text.")))?;
            read_and_sniff_image(
                Path::new(p),
                ICON_MAX_BYTES,
                false,
                &format!("icons[{idx}].source_path"),
            )?
        };

        let size_dir = if fmt == "svg" { "scalable" } else { "128x128" };
        let dir_rel = format!("{size_dir}/{category}");
        let rel_path = format!("{dir_rel}/{icon_name}.{fmt}");
        let dest = theme_dir.join(&rel_path);
        check_dir_no_symlink(&theme_dir.join(size_dir))?;
        check_dir_no_symlink(&theme_dir.join(&dir_rel))?;
        check_dest_no_symlink(&dest)?;

        icons.push(IconEntryPlan {
            category: category.to_string(),
            name: icon_name.to_string(),
            dir_rel,
            rel_path,
            dest,
            bytes,
        });
    }

    Ok(IconThemePlan {
        id: id.to_string(),
        name,
        comment,
        inherits,
        theme_dir,
        exists,
        icons,
        apply,
    })
}

fn render_index_theme(name: &str, comment: &str, inherits: &[String], dirs: &BTreeSet<String>) -> String {
    let dir_list: Vec<&str> = dirs.iter().map(String::as_str).collect();
    let mut out = format!(
        "[Icon Theme]\n\
         Name={name}\n\
         Comment={comment}\n\
         Inherits={}\n\
         Directories={}\n\n",
        inherits.join(","),
        dir_list.join(","),
    );
    for d in dirs {
        let Some((size_dir, cat)) = d.split_once('/') else {
            continue;
        };
        let size = if size_dir == "128x128" { 128 } else { 48 };
        out.push_str(&format!(
            "[{d}]\n\
             Size={size}\n\
             MinSize=16\n\
             MaxSize=512\n\
             Context={}\n\
             Type=Scalable\n\n",
            icon_context(cat),
        ));
    }
    out
}

#[derive(Debug)]
struct IconThemeSaveOwn {
    dev: bool,
    id: String,
    name: String,
    comment: String,
    inherits: Vec<String>,
    theme_dir: PathBuf,
    icons: Vec<IconEntryPlan>,
    apply: bool,
}

impl Own for IconThemeSaveOwn {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        check_dir_no_symlink(&self.theme_dir)?;
        fs::create_dir_all(&self.theme_dir).map_err(|e| {
            failed(format!(
                "Could not create `{}`: {e}",
                self.theme_dir.display()
            ))
        })?;

        let mut dirs = BTreeSet::new();
        for icon in &self.icons {
            write_atomic_no_symlink(&icon.dest, &icon.bytes)?;
            dirs.insert(icon.dir_rel.clone());
        }

        // Preserve any existing scalable/<cat> and 128x128/<cat> directories.
        for size_dir in ["scalable", "128x128"] {
            let base = self.theme_dir.join(size_dir);
            let Ok(meta) = fs::symlink_metadata(&base) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(&base) else {
                continue;
            };
            for entry in entries.flatten() {
                let Some(cat) = entry.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                if !ICON_CATEGORIES.contains(&cat.as_str()) {
                    continue;
                }
                if let Ok(m) = fs::symlink_metadata(entry.path()) {
                    if m.file_type().is_dir() && !m.file_type().is_symlink() {
                        dirs.insert(format!("{size_dir}/{cat}"));
                    }
                }
            }
        }

        let index_text = render_index_theme(&self.name, &self.comment, &self.inherits, &dirs);
        write_atomic_no_symlink(&self.theme_dir.join("index.theme"), index_text.as_bytes())?;

        // Invalidate Plasma icon cache if present as a regular file.
        let mut cache_cleared = false;
        if let Some(cache) = cache_dir() {
            let kcache = cache.join("icon-cache.kcache");
            if let Ok(meta) = fs::symlink_metadata(&kcache) {
                if meta.file_type().is_file() && fs::remove_file(&kcache).is_ok() {
                    cache_cleared = true;
                }
            }
        }

        // Best-effort sycoca refresh when kbuildsycoca6 is present.
        if let Some(sycoca) = resolve_bin("kbuildsycoca6", self.dev) {
            let _ = run_cmd(&sycoca, &["--noincremental".to_string()], ctx.deadline);
        }

        let live_reload = if self.apply {
            let kw = resolve_bin("kwriteconfig6", self.dev).ok_or_else(|| {
                failed("`kwriteconfig6` is not installed on this system.")
            })?;
            let args = vec![
                "--file".to_string(),
                "kdeglobals".to_string(),
                "--group".to_string(),
                "Icons".to_string(),
                "--key".to_string(),
                "Theme".to_string(),
                "--type".to_string(),
                "string".to_string(),
                "--notify".to_string(),
                "--".to_string(),
                self.id.clone(),
            ];
            let out = run_cmd(&kw, &args, ctx.deadline).map_err(failed)?;
            if !out.ok {
                return Err(failed(format!(
                    "Icon theme saved to `{}`, but `kwriteconfig6` failed (exit {}): {}",
                    self.theme_dir.display(),
                    out.code,
                    first_err(&out)
                )));
            }
            notify_global_settings(self.dev, 4, ctx.deadline)
        } else {
            json!({"status": "skipped"})
        };

        let written: Vec<String> = self.icons.iter().map(|i| i.rel_path.clone()).collect();
        Ok(json!({
            "id": self.id,
            "name": self.name,
            "path": self.theme_dir.to_string_lossy(),
            "inherits": self.inherits,
            "icons_written": written,
            "applied": self.apply,
            "cache_cleared": cache_cleared,
            "live_reload": live_reload,
        }))
    }
}

fn build_icon_theme_save(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let spec = call
        .args()
        .get("spec")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| bad_request("`spec` must be an object."))?;
    let plan = plan_icon_theme_save(&spec, context.dev)?;
    Ok(Prepared::Read(OpRead::own_within(
        IconThemeSaveOwn {
            dev: context.dev,
            id: plan.id,
            name: plan.name,
            comment: plan.comment,
            inherits: plan.inherits,
            theme_dir: plan.theme_dir,
            icons: plan.icons,
            apply: plan.apply,
        },
        KDE_LIMIT,
    )))
}
