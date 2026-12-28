//! KDE Plasma 6 look-and-feel personalization and user-scoped System Settings
//! tools (feature `system`).
//!
//! Hidden completely when KDE Plasma 6 is not installed (see [`offered`] and
//! `ops::kde::available`). Every mutating tool validates inputs first and then
//! goes through `ask::need` with `Who::Person`, so no root privilege is used
//! and the person confirms every change.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::{
    args, bad, confirmed_name, confirmed_words, failed, go, op_named, question, refused, reply,
    word, Caller, Doc, Out, Plan,
};
use crate::ops::kde;

const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// Curated System Settings examples returned when `kde_setting_get` is called
/// without `file`.
const COMMON_SETTINGS: &[(&str, &[&str], &str, &str)] = &[
    ("kdeglobals", &["KDE"], "LookAndFeelPackage", "Active Global Theme id"),
    ("kdeglobals", &["General"], "ColorScheme", "Active color scheme name"),
    ("kdeglobals", &["General"], "AccentColor", "Custom accent color (r,g,b)"),
    ("kdeglobals", &["General"], "accentColorFromWallpaper", "Derive accent color from wallpaper (bool)"),
    ("kdeglobals", &["Icons"], "Theme", "Icon theme id"),
    ("kdeglobals", &["KDE"], "widgetStyle", "Qt widget style (e.g. Breeze)"),
    ("kdeglobals", &["General"], "font", "Default UI font"),
    ("kdeglobals", &["General"], "fixed", "Monospace font"),
    ("kdeglobals", &["WM"], "activeFont", "Window titlebar font"),
    ("plasmarc", &["Theme"], "name", "Plasma desktop style name"),
    ("kcminputrc", &["Mouse"], "cursorTheme", "Cursor theme id"),
    ("kcminputrc", &["Mouse"], "cursorSize", "Cursor size in pixels"),
    ("kwinrc", &["Windows"], "FocusPolicy", "Window focus policy"),
    ("kwinrc", &["Desktops"], "Number", "Number of virtual desktops"),
    ("kwinrc", &["NightColor"], "Active", "Night Light enabled (bool)"),
    ("kwinrc", &["NightColor"], "NightTemperature", "Night Light color temperature (K)"),
    ("kwinrc", &["Plugins"], "blurEnabled", "KWin blur effect enabled (bool)"),
    ("kxkbrc", &["Layout"], "LayoutList", "Keyboard layouts (comma-separated)"),
    ("ksmserverrc", &["General"], "loginMode", "Session restore mode"),
    ("kscreenlockerrc", &["Daemon"], "Timeout", "Screen lock idle timeout (minutes)"),
    ("baloofilerc", &["Basic Settings"], "Indexing-Enabled", "Baloo file indexing enabled (bool)"),
];

/// Whether KDE Plasma 6 was detected when the server started, and with it all
/// `kde_*` tools, the instructions bullet, and the `kde-personalization` skill.
pub(crate) fn offered() -> bool {
    static THERE: OnceLock<bool> = OnceLock::new();
    *THERE.get_or_init(kde::available)
}

fn read_cmd_output(dev: bool, name: &str, argv: &[&str]) -> Result<String, crate::ask::Stop> {
    let bin = kde::resolve_bin(name, dev)
        .ok_or_else(|| failed(format!("`{name}` is not installed on this system.")))?;
    let argv: Vec<String> = argv.iter().map(|s| (*s).to_string()).collect();
    let out = kde::run_cmd(&bin, &argv, Instant::now() + READ_TIMEOUT).map_err(failed)?;
    if !out.ok {
        let detail = if !out.stderr.trim().is_empty() {
            out.stderr.trim()
        } else {
            out.stdout.trim()
        };
        return Err(failed(format!(
            "`{name}` ended with exit code {}: {}",
            out.code,
            word(detail, 400)
        )));
    }
    Ok(out.stdout)
}

fn clean_list_lines(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| crate::clean::clean(l, 200))
        .collect()
}

fn q_arg(s: &str) -> String {
    crate::ask::quoted(s)
}

fn user_cmd(bin: &str, argv: &[String]) -> String {
    let mut parts = Vec::with_capacity(argv.len() + 1);
    parts.push(bin.to_string());
    for a in argv {
        parts.push(q_arg(a));
    }
    parts.join(" ")
}

fn run_confirmed(
    caller: &Caller,
    tool: &'static str,
    plan: &Plan,
) -> Result<(Value, crate::ask::ConfirmedBy), crate::ask::Stop> {
    let started = go(caller, tool, plan, None)?;
    match started.answer {
        Some(val) => Ok((val, started.confirmed)),
        None => Err(failed(
            "The change started a run instead of completing directly. This is a fault in this program.",
        )),
    }
}

// ------------------------------------------------------------------- kde_look

pub(super) fn kde_look(arguments: &Value, caller: &Caller) -> Out {
    let given = args(arguments, "kde_look", &["what"])?;
    let what = given.text("what")?.unwrap_or("overview");
    let dev = caller.options.dev;
    let mut doc = Doc::new();

    match what {
        "overview" => {
            let get = |file: &str, group: &str, key: &str| {
                kde::kreadconfig(dev, file, &[group.to_string()], key, None)
                    .ok()
                    .flatten()
            };
            let current = json!({
                "global_theme": get("kdeglobals", "KDE", "LookAndFeelPackage"),
                "color_scheme": get("kdeglobals", "General", "ColorScheme"),
                "accent_color": get("kdeglobals", "General", "AccentColor"),
                "accent_from_wallpaper": get("kdeglobals", "General", "accentColorFromWallpaper"),
                "desktop_theme": get("plasmarc", "Theme", "name"),
                "icon_theme": get("kdeglobals", "Icons", "Theme"),
                "widget_style": get("kdeglobals", "KDE", "widgetStyle"),
                "cursor_theme": get("kcminputrc", "Mouse", "cursorTheme"),
                "cursor_size": get("kcminputrc", "Mouse", "cursorSize"),
                "font_general": get("kdeglobals", "General", "font"),
                "font_fixed": get("kdeglobals", "General", "fixed"),
                "font_window_title": get("kdeglobals", "WM", "activeFont"),
                "wallpapers": kde::read_active_wallpapers(),
                "panels": kde::read_panels(),
            });
            let tools = kde::tool_availability(dev);
            doc.line("Current KDE Plasma look-and-feel (user scope):");
            let show_opt = |doc: &mut Doc, label: &str, key: &str| {
                let val = current[key].as_str().unwrap_or("(default / unset)");
                doc.line(format!("- {label}: {}", word(val, 160)));
            };
            show_opt(&mut doc, "Global theme", "global_theme");
            show_opt(&mut doc, "Color scheme", "color_scheme");
            show_opt(&mut doc, "Accent color", "accent_color");
            show_opt(&mut doc, "Plasma desktop style", "desktop_theme");
            show_opt(&mut doc, "Icon theme", "icon_theme");
            show_opt(&mut doc, "Widget style", "widget_style");
            show_opt(&mut doc, "Cursor theme", "cursor_theme");
            show_opt(&mut doc, "Cursor size", "cursor_size");
            show_opt(&mut doc, "General font", "font_general");
            show_opt(&mut doc, "Monospace font", "font_fixed");
            let wps = current["wallpapers"].as_array().map_or(0, Vec::len);
            let panels = current["panels"].as_array().map_or(0, Vec::len);
            doc.line(format!("- Active wallpapers configured: {wps}; panels detected: {panels}."));
            doc.line("Use `kde_look` with `what` set to `global_themes`, `color_schemes`, `desktop_themes`, `cursor_themes`, `icon_themes`, `wallpapers`, `fonts`, or `panel` for details.");
            reply(doc, json!({"what": what, "current": current, "tools": tools}))
        }
        "global_themes" => {
            let raw = read_cmd_output(dev, "plasma-apply-lookandfeel", &["--list"])?;
            let items = clean_list_lines(&raw);
            doc.line(format!("{} global theme(s) available:", items.len()));
            doc.quoted("plasma-apply-lookandfeel --list", &raw, 6_000);
            reply(doc, json!({"what": what, "items": items}))
        }
        "color_schemes" => {
            let raw = read_cmd_output(dev, "plasma-apply-colorscheme", &["--list-schemes"])?;
            let items = clean_list_lines(&raw);
            doc.line(format!("{} color scheme(s) available:", items.len()));
            doc.quoted("plasma-apply-colorscheme --list-schemes", &raw, 6_000);
            reply(doc, json!({"what": what, "items": items}))
        }
        "desktop_themes" => {
            let raw = read_cmd_output(dev, "plasma-apply-desktoptheme", &["--list-themes"])?;
            let items = clean_list_lines(&raw);
            doc.line(format!("{} Plasma desktop style(s) available:", items.len()));
            doc.quoted("plasma-apply-desktoptheme --list-themes", &raw, 6_000);
            reply(doc, json!({"what": what, "items": items}))
        }
        "cursor_themes" => {
            let raw = read_cmd_output(dev, "plasma-apply-cursortheme", &["--list-themes"])?;
            let items = clean_list_lines(&raw);
            doc.line(format!("{} cursor theme(s) available:", items.len()));
            doc.quoted("plasma-apply-cursortheme --list-themes", &raw, 6_000);
            reply(doc, json!({"what": what, "items": items}))
        }
        "icon_themes" => {
            let active = kde::kreadconfig(dev, "kdeglobals", &["Icons".to_string()], "Theme", None)
                .ok()
                .flatten();
            let themes = kde::list_icon_themes();
            doc.line(format!(
                "{} icon theme(s) installed (active: {}).",
                themes.len(),
                active.as_deref().unwrap_or("(default / unset)")
            ));
            let mut block = String::new();
            for t in &themes {
                let id = t["id"].as_str().unwrap_or("");
                let name = t["name"].as_str().unwrap_or(id);
                let mark = if active.as_deref() == Some(id) { "* " } else { "  " };
                block.push_str(&format!("{mark}{id} ({name})\n"));
            }
            if !block.is_empty() {
                doc.quoted("installed icon themes", &block, 6_000);
            }
            reply(doc, json!({"what": what, "active": active, "items": themes}))
        }
        "wallpapers" => {
            let active = kde::read_active_wallpapers();
            let installed = kde::list_wallpapers();
            doc.line(format!(
                "{} active wallpaper entry(ies), {} installed wallpaper(s).",
                active.len(),
                installed.len()
            ));
            if !active.is_empty() {
                doc.quoted("active wallpapers", &active.join("\n"), 2_000);
            }
            let list_text: String = installed
                .iter()
                .map(|w| {
                    format!(
                        "{} ({}) - {}\n",
                        w["name"].as_str().unwrap_or(""),
                        w["kind"].as_str().unwrap_or(""),
                        w["path"].as_str().unwrap_or("")
                    )
                })
                .collect();
            if !list_text.is_empty() {
                doc.quoted("installed wallpapers", &list_text, 4_000);
            }
            reply(doc, json!({"what": what, "active": active, "items": installed}))
        }
        "fonts" => {
            let mut fonts = Map::new();
            doc.line("Current KDE font settings:");
            for &(role, group, key) in kde::FONT_ROLES {
                let val = kde::kreadconfig(dev, "kdeglobals", &[group.to_string()], key, None)
                    .ok()
                    .flatten();
                doc.line(format!(
                    "- {role} ({group}/{key}): {}",
                    val.as_deref().map(|v| word(v, 160)).unwrap_or_else(|| "(default / unset)".to_string())
                ));
                fonts.insert(role.to_string(), json!(val));
            }
            reply(doc, json!({"what": what, "fonts": fonts}))
        }
        "panel" => {
            let panels = kde::read_panels();
            doc.line(format!("{} Plasma panel(s) detected:", panels.len()));
            for p in &panels {
                doc.line(format!(
                    "- Panel {}: location={}, alignment={}, visibility={}, floating={}, height={}",
                    p["id"].as_str().unwrap_or("?"),
                    p["location"].as_str().unwrap_or("?"),
                    p["alignment"].as_str().unwrap_or("?"),
                    p["visibility"].as_str().unwrap_or("?"),
                    p.get("floating").and_then(Value::as_bool).map_or("?", |b| if b { "true" } else { "false" }),
                    p.get("height").and_then(Value::as_u64).map_or_else(|| "?".to_string(), |n| n.to_string()),
                ));
            }
            reply(doc, json!({"what": what, "panels": panels}))
        }
        _ => Err(bad(
            "`what` must be one of: overview, global_themes, color_schemes, desktop_themes, cursor_themes, icon_themes, wallpapers, fonts, panel.",
        )),
    }
}

// --------------------------------------------------------------- kde_look_set

pub(super) fn kde_look_set(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "kde_look_set",
        &[
            "global_theme",
            "reset_layout",
            "color_scheme",
            "accent_color",
            "desktop_theme",
            "cursor_theme",
            "cursor_size",
            "icon_theme",
            "widget_style",
            "wallpaper",
            "wallpaper_fill_mode",
            "fonts",
            "panel",
        ],
    )?;
    let spec_obj = given.0.clone();
    let look_plan = kde::plan_look_steps(&spec_obj, caller.options.dev)?;
    let op = op_named(caller, "kde.look_set")?;
    let commands: Vec<String> = look_plan
        .steps
        .iter()
        .map(|s| {
            let bin = s
                .bin
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("kde-tool");
            user_cmd(bin, &s.args)
        })
        .collect();
    let reset = spec_obj
        .get("reset_layout")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut text = format!(
        "Apply KDE Plasma look-and-feel changes for this account on {}:\n",
        crate::mcp::system()
    );
    for d in &look_plan.descriptions {
        text.push_str(&format!("- {d}\n"));
    }
    if reset {
        text.push_str("This resets your Plasma panel and widget layout to the theme default.\n");
    }
    text.push_str(&format!("Command: {}", commands.join(" && ")));
    let plan = Plan {
        op,
        args: json!({ "spec": Value::Object(spec_obj) }),
        question: Some(question(text, "Apply look changes", "Keep current look")?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let (answer, confirmed) = run_confirmed(caller, "kde_look_set", &plan)?;
    let mut doc = Doc::new();
    doc.line("Applied KDE Plasma look-and-feel changes:");
    for d in &look_plan.descriptions {
        doc.line(format!("- {d}"));
    }
    let said = confirmed_words(confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    let mut out = answer;
    if let Some(m) = out.as_object_mut() {
        m.insert("confirmed_by".to_string(), json!(confirmed_name(confirmed)));
    }
    reply(doc, out)
}

// ------------------------------------------------------ kde_color_scheme_save

pub(super) fn kde_color_scheme_save(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "kde_color_scheme_save",
        &["preset", "id", "name", "palette", "apply"],
    )?;
    let spec_obj = given.0.clone();
    let scheme = kde::plan_color_scheme(&spec_obj, caller.options.dev)?;
    let op = op_named(caller, "kde.color_scheme_save")?;

    let mut text = format!(
        "Save a KDE Plasma color scheme for this account on {}:\n",
        crate::mcp::system()
    );
    text.push_str(&format!("- Scheme: {} (`{}`)\n", scheme.name, scheme.id));
    if let Some(preset) = &scheme.preset {
        text.push_str(&format!("- Preset: {preset}\n"));
    }
    text.push_str(&format!(
        "- File: {}{}\n",
        scheme.path.display(),
        if scheme.exists {
            " (overwrites existing file)"
        } else {
            ""
        }
    ));
    text.push_str(&format!(
        "- Colors: surface={}, text={}, accent={}, band={}\n",
        scheme.summary["surface"].as_str().unwrap_or(""),
        scheme.summary["text"].as_str().unwrap_or(""),
        scheme.summary["accent"].as_str().unwrap_or(""),
        scheme.summary["band"].as_str().unwrap_or(""),
    ));
    if scheme.apply {
        text.push_str(&format!(
            "Command: plasma-apply-colorscheme {}",
            q_arg(&scheme.id)
        ));
    } else {
        text.push_str("Will save the file without applying it.");
    }

    let plan = Plan {
        op,
        args: json!({ "spec": Value::Object(spec_obj) }),
        question: Some(question(
            text,
            if scheme.apply {
                "Save and apply scheme"
            } else {
                "Save scheme"
            },
            "Cancel",
        )?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let (answer, confirmed) = run_confirmed(caller, "kde_color_scheme_save", &plan)?;
    let mut doc = Doc::new();
    if scheme.apply {
        doc.line(format!(
            "Saved and applied KDE color scheme `{}` ({}).",
            scheme.id,
            scheme.path.display()
        ));
    } else {
        doc.line(format!(
            "Saved KDE color scheme `{}` ({}).",
            scheme.id,
            scheme.path.display()
        ));
    }
    let said = confirmed_words(confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    let mut out = answer;
    if let Some(m) = out.as_object_mut() {
        m.insert("confirmed_by".to_string(), json!(confirmed_name(confirmed)));
    }
    reply(doc, out)
}

// --------------------------------------------------------- kde_wallpaper_save

pub(super) fn kde_wallpaper_save(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "kde_wallpaper_save",
        &["source_path", "svg", "id", "move_source", "apply", "fill_mode"],
    )?;
    let spec_obj = given.0.clone();
    let wp = kde::plan_wallpaper_save(&spec_obj, caller.options.dev)?;
    let op = op_named(caller, "kde.wallpaper_save")?;

    let mut text = format!(
        "Save a KDE Plasma wallpaper for this account on {}:\n",
        crate::mcp::system()
    );
    match &wp.source_path {
        Some(src) => {
            text.push_str(&format!(
                "- Source: {} ({}{})\n",
                src.display(),
                if wp.same_file {
                    "already at destination"
                } else if wp.move_source {
                    "MOVE - source file will be removed"
                } else {
                    "copy"
                },
                if wp.move_source && !wp.same_file { "!" } else { "" }
            ));
        }
        None => {
            text.push_str("- Source: inline SVG wallpaper\n");
        }
    }
    text.push_str(&format!(
        "- Destination: {}{}\n",
        wp.path.display(),
        if wp.exists && !wp.same_file {
            " (overwrites existing file)"
        } else {
            ""
        }
    ));
    text.push_str(&format!(
        "- Format: {} ({} bytes)\n",
        wp.format,
        wp.bytes.len()
    ));
    if wp.apply {
        let mut argv = Vec::new();
        if let Some(ref mode) = wp.fill_mode {
            argv.push("--fill-mode".to_string());
            argv.push(mode.clone());
        }
        argv.push(wp.path.to_string_lossy().into_owned());
        text.push_str(&format!(
            "Command: {}",
            user_cmd("plasma-apply-wallpaperimage", &argv)
        ));
    } else {
        text.push_str("Will save the wallpaper without applying it.");
    }

    let plan = Plan {
        op,
        args: json!({ "spec": Value::Object(spec_obj) }),
        question: Some(question(
            text,
            if wp.apply {
                if wp.move_source && !wp.same_file {
                    "Move and apply wallpaper"
                } else {
                    "Save and apply wallpaper"
                }
            } else if wp.move_source && !wp.same_file {
                "Move wallpaper"
            } else {
                "Save wallpaper"
            },
            "Cancel",
        )?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let (answer, confirmed) = run_confirmed(caller, "kde_wallpaper_save", &plan)?;
    let mut doc = Doc::new();
    doc.line(if wp.apply {
        format!("Saved and applied wallpaper `{}` ({}).", wp.id, wp.path.display())
    } else {
        format!("Saved wallpaper `{}` ({}).", wp.id, wp.path.display())
    });
    if let Some(err) = answer.get("source_remove_error").and_then(Value::as_str) {
        doc.line(format!("Warning: source file could not be removed: {err}"));
    }
    let said = confirmed_words(confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    let mut out = answer;
    if let Some(m) = out.as_object_mut() {
        m.insert("confirmed_by".to_string(), json!(confirmed_name(confirmed)));
    }
    reply(doc, out)
}

// -------------------------------------------------------- kde_icon_theme_save

pub(super) fn kde_icon_theme_save(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "kde_icon_theme_save",
        &["id", "name", "comment", "inherits", "icons", "apply"],
    )?;
    let spec_obj = given.0.clone();
    let theme = kde::plan_icon_theme_save(&spec_obj, caller.options.dev)?;
    let op = op_named(caller, "kde.icon_theme_save")?;

    let preview_names: Vec<String> = theme
        .icons
        .iter()
        .take(8)
        .map(|i| format!("{}/{}", i.category, i.name))
        .collect();
    let extra = theme.icons.len().saturating_sub(preview_names.len());
    let listed = if extra > 0 {
        format!("{}, ... and {extra} more", preview_names.join(", "))
    } else {
        preview_names.join(", ")
    };

    let mut text = format!(
        "Save a custom KDE icon theme for this account on {}:\n",
        crate::mcp::system()
    );
    text.push_str(&format!(
        "- Theme: {} (`{}`)\n- Folder: {}{}\n- Inherits: {}\n- Icons ({}): {}\n",
        theme.name,
        theme.id,
        theme.theme_dir.display(),
        if theme.exists {
            " (updates existing pack, keeping other icons)"
        } else {
            ""
        },
        theme.inherits.join(", "),
        theme.icons.len(),
        listed,
    ));
    if theme.apply {
        text.push_str(&format!(
            "Will clear icon-cache.kcache and run: kwriteconfig6 --file kdeglobals --group Icons --key Theme --type string --notify -- {}",
            q_arg(&theme.id)
        ));
    } else {
        text.push_str("Will save the icon pack and clear icon-cache.kcache without activating it.");
    }

    let plan = Plan {
        op,
        args: json!({ "spec": Value::Object(spec_obj) }),
        question: Some(question(
            text,
            if theme.apply {
                "Save and apply icon theme"
            } else {
                "Save icon theme"
            },
            "Cancel",
        )?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let (answer, confirmed) = run_confirmed(caller, "kde_icon_theme_save", &plan)?;
    let mut doc = Doc::new();
    doc.line(if theme.apply {
        format!(
            "Saved and applied icon theme `{}` ({} icon(s) in {}).",
            theme.id,
            theme.icons.len(),
            theme.theme_dir.display()
        )
    } else {
        format!(
            "Saved icon theme `{}` ({} icon(s) in {}).",
            theme.id,
            theme.icons.len(),
            theme.theme_dir.display()
        )
    });
    let said = confirmed_words(confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    let mut out = answer;
    if let Some(m) = out.as_object_mut() {
        m.insert("confirmed_by".to_string(), json!(confirmed_name(confirmed)));
    }
    reply(doc, out)
}

pub(super) fn kde_setting_get(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "kde_setting_get",
        &["file", "groups", "key", "default"],
    )?;
    let Some(file) = given.text("file")? else {
        let mut doc = Doc::new();
        doc.line("Allowed KDE System Settings config files (user scope under ~/.config):");
        doc.line(format!("- Readable: {}", kde::READABLE_FILES.join(", ")));
        doc.line(format!("- Writable: {}", kde::WRITABLE_FILES.join(", ")));
        doc.line("Common settings:");
        let mut common = Vec::new();
        for &(f, groups, key, desc) in COMMON_SETTINGS {
            doc.line(format!("- {f} [{}] {key}: {desc}", groups.join("][")));
            common.push(json!({
                "file": f,
                "groups": groups,
                "key": key,
                "description": desc,
            }));
        }
        return reply(
            doc,
            json!({
                "readable_files": kde::READABLE_FILES,
                "writable_files": kde::WRITABLE_FILES,
                "common_settings": common,
            }),
        );
    };
    kde::validate_readable_file(file)?;
    let groups_val = given
        .0
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("`groups` is required when `file` is given (array of 1 to 6 group names)."))?;
    let mut groups = Vec::with_capacity(groups_val.len());
    for g in groups_val {
        let s = g
            .as_str()
            .ok_or_else(|| bad("`groups` entries must be strings."))?;
        groups.push(s.to_string());
    }
    kde::validate_groups_slice(&groups)?;
    let key = given.need("key")?;
    kde::validate_key_name(key)?;
    let default = given.text("default")?;
    let value = kde::kreadconfig(caller.options.dev, file, &groups, key, default).map_err(failed)?;
    let mut doc = Doc::new();
    let header = format!("{file} [{}] {key}", groups.join("]["));
    match &value {
        Some(v) => {
            doc.line(format!("{header}:"));
            doc.quoted("kreadconfig6", v, 4_000);
        }
        None => {
            doc.line(format!("{header} is unset (no user or default value)."));
        }
    }
    reply(
        doc,
        json!({
            "file": file,
            "groups": groups,
            "key": key,
            "value": value,
            "writable": kde::WRITABLE_FILES.contains(&file),
        }),
    )
}

// ------------------------------------------------------------ kde_setting_set

pub(super) fn kde_setting_set(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "kde_setting_set",
        &["file", "groups", "key", "value", "type", "delete", "reload"],
    )?;
    let file = given.need("file")?;
    let groups_val = given
        .0
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("`groups` is required (array of 1 to 6 group names)."))?;
    let mut groups = Vec::with_capacity(groups_val.len());
    for g in groups_val {
        let s = g
            .as_str()
            .ok_or_else(|| bad("`groups` entries must be strings."))?;
        groups.push(s.to_string());
    }
    let key = given.need("key")?;
    let delete = given.flag("delete")?;
    let value = given.text("value")?;
    let typ = given.text("type")?.unwrap_or("string");
    let reload = match given.0.get("reload") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad("`reload` must be true or false.")),
    };

    let op = op_named(caller, "kde.setting_set")?;
    let mut op_args = json!({
        "file": file,
        "groups": groups,
        "key": key,
        "type": typ,
        "delete": delete,
        "reload": reload,
    });
    if let Some(v) = value {
        op_args["value"] = json!(v);
    }
    // Validate strictly before reading current state or asking the person.
    crate::ops::check(op, &op_args, caller.side.by())?;
    if kde::is_restricted_write(file, &groups) {
        return Err(refused(
            "Writing `KDE Action Restrictions` in `kdeglobals` is not allowed through recmcp.",
        ));
    }
    match (delete, value) {
        (true, Some(_)) => return Err(bad("Pass either `delete: true` or `value`, not both.")),
        (false, None) => return Err(bad("`value` is required unless `delete` is true.")),
        (false, Some(v)) => kde::validate_setting_value(v, typ)?,
        (true, None) => {}
    }

    let before = kde::kreadconfig(caller.options.dev, file, &groups, key, None)
        .ok()
        .flatten();
    let mut cli_args = vec!["--file".to_string(), file.to_string()];
    for g in &groups {
        cli_args.push("--group".to_string());
        cli_args.push(g.clone());
    }
    cli_args.push("--key".to_string());
    cli_args.push(key.to_string());
    if delete {
        cli_args.push("--delete".to_string());
        cli_args.push("--notify".to_string());
    } else {
        cli_args.push("--type".to_string());
        cli_args.push(typ.to_string());
        cli_args.push("--notify".to_string());
        cli_args.push("--".to_string());
        cli_args.push(value.unwrap_or_default().to_string());
    }

    let mut text = format!(
        "Change a KDE System Setting for this account on {}:\nFile: ~/.config/{file}\nSection: [{}]\nKey: {key}\nBefore: {}\nAfter: {}\n",
        crate::mcp::system(),
        groups.join("]["),
        before.as_deref().map(|v| word(v, 160)).unwrap_or_else(|| "(unset)".to_string()),
        if delete {
            "(delete / reset to default)".to_string()
        } else {
            format!("{} ({typ})", word(value.unwrap_or_default(), 160))
        },
    );
    if !delete && kde::is_screenlock_disable(file, &groups, key, value.unwrap_or_default()) {
        text.push_str("WARNING: this weakens or disables screen locking for your session.\n");
    }
    text.push_str(&format!("Command: {}", user_cmd("kwriteconfig6", &cli_args)));

    let plan = Plan {
        op,
        args: op_args,
        question: Some(question(
            text,
            if delete { "Reset setting" } else { "Save setting" },
            "Keep current value",
        )?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let (answer, confirmed) = run_confirmed(caller, "kde_setting_set", &plan)?;
    let mut doc = Doc::new();
    if delete {
        doc.line(format!("Deleted {file} [{}] {key} (reset to default).", groups.join("][")));
    } else {
        doc.line(format!("Updated {file} [{}] {key}.", groups.join("][")));
    }
    let said = confirmed_words(confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    let mut out = answer;
    if let Some(m) = out.as_object_mut() {
        m.insert("before".to_string(), json!(before));
        m.insert("confirmed_by".to_string(), json!(confirmed_name(confirmed)));
    }
    reply(doc, out)
}

// ----------------------------------------------------------- kde_display_get

pub(super) fn kde_display_get(arguments: &Value, caller: &Caller) -> Out {
    args(arguments, "kde_display_get", &[])?;
    let raw = read_cmd_output(caller.options.dev, "kscreen-doctor", &["--json"])?;
    let parsed: Value = serde_json::from_str(raw.trim()).unwrap_or(Value::Null);
    let mut doc = Doc::new();
    if let Some(outputs) = parsed.get("outputs").and_then(Value::as_array) {
        doc.line(format!("{} display output(s):", outputs.len()));
        for o in outputs {
            let name = o["name"].as_str().unwrap_or("?");
            let enabled = o["enabled"].as_bool().unwrap_or(false);
            let connected = o["connected"].as_bool().unwrap_or(false);
            let scale = o["scale"].as_f64().map_or_else(|| "?".to_string(), kde::format_scale);
            let current_mode = o["currentModeId"].as_str().unwrap_or("?");
            doc.line(format!(
                "- {name}: connected={connected}, enabled={enabled}, scale={scale}, modeId={current_mode}"
            ));
        }
        return reply(doc, json!({ "outputs": outputs }));
    }
    doc.line("Display configuration from kscreen-doctor:");
    doc.quoted("kscreen-doctor --json", &raw, 8_000);
    reply(doc, json!({ "raw": crate::clean::clean(&raw, 4_000) }))
}

// ----------------------------------------------------------- kde_display_set

pub(super) fn kde_display_set(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "kde_display_set",
        &["output", "enable", "mode", "scale", "rotation"],
    )?;
    let output = given.need("output")?;
    let mut op_args = json!({ "output": output });
    let mut changes = Vec::new();
    let mut cli_args = Vec::new();

    if let Some(v) = given.0.get("enable").filter(|v| !v.is_null()) {
        let en = v
            .as_bool()
            .ok_or_else(|| bad("`enable` must be true or false."))?;
        op_args["enable"] = json!(en);
        cli_args.push(format!("output.{output}.{}", if en { "enable" } else { "disable" }));
        changes.push(if en {
            "enable output".to_string()
        } else {
            "DISABLE output (screen will go blank)".to_string()
        });
    }
    if let Some(mode) = given.text("mode")? {
        op_args["mode"] = json!(mode);
        cli_args.push(format!("output.{output}.mode.{mode}"));
        changes.push(format!("mode -> {mode}"));
    }
    if let Some(v) = given.0.get("scale").filter(|v| !v.is_null()) {
        let sc = v
            .as_f64()
            .ok_or_else(|| bad("`scale` must be a number between 0.5 and 4.0."))?;
        op_args["scale"] = json!(sc);
        cli_args.push(format!("output.{output}.scale.{}", kde::format_scale(sc)));
        changes.push(format!("scale -> {}", kde::format_scale(sc)));
    }
    if let Some(rot) = given.text("rotation")? {
        op_args["rotation"] = json!(rot);
        cli_args.push(format!("output.{output}.rotation.{rot}"));
        changes.push(format!("rotation -> {rot}"));
    }
    if changes.is_empty() {
        return Err(bad(
            "Specify at least one of `enable`, `mode`, `scale`, or `rotation`.",
        ));
    }

    let op = op_named(caller, "kde.display_set")?;
    crate::ops::check(op, &op_args, caller.side.by())?;
    let mut text = format!(
        "Change display `{output}` on {}:\n",
        crate::mcp::system()
    );
    for c in &changes {
        text.push_str(&format!("- {c}\n"));
    }
    text.push_str(&format!("Command: {}", user_cmd("kscreen-doctor", &cli_args)));
    let plan = Plan {
        op,
        args: op_args,
        question: Some(question(text, "Apply display change", "Keep current display")?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let (answer, confirmed) = run_confirmed(caller, "kde_display_set", &plan)?;
    let mut doc = Doc::new();
    doc.line(format!("Updated display `{output}`: {}.", changes.join(", ")));
    let said = confirmed_words(confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    let mut out = answer;
    if let Some(m) = out.as_object_mut() {
        m.insert("confirmed_by".to_string(), json!(confirmed_name(confirmed)));
    }
    reply(doc, out)
}

// ------------------------------------------------------------- kde_power_get

fn parse_power_profiles(raw: &str) -> Vec<String> {
    let mut profiles = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim().trim_start_matches('*').trim();
        if let Some(name) = trimmed.strip_suffix(':') {
            if kde::POWER_PROFILES.contains(&name) && !profiles.iter().any(|p| p == name) {
                profiles.push(name.to_string());
            }
        }
    }
    profiles
}

pub(super) fn kde_power_get(arguments: &Value, caller: &Caller) -> Out {
    args(arguments, "kde_power_get", &[])?;
    let dev = caller.options.dev;
    let active = read_cmd_output(dev, "powerprofilesctl", &["get"])?
        .trim()
        .to_string();
    let list_raw = read_cmd_output(dev, "powerprofilesctl", &["list"])?;
    let available = parse_power_profiles(&list_raw);
    let mut doc = Doc::new();
    doc.line(format!(
        "Active power profile: {}. Available: {}.",
        word(&active, 40),
        if available.is_empty() {
            "(none parsed)".to_string()
        } else {
            available.join(", ")
        }
    ));
    doc.quoted("powerprofilesctl list", &list_raw, 4_000);
    reply(doc, json!({ "active": active, "available": available }))
}

// ------------------------------------------------------------- kde_power_set

pub(super) fn kde_power_set(arguments: &Value, caller: &Caller) -> Out {
    let given = args(arguments, "kde_power_set", &["profile"])?;
    let profile = given.need("profile")?;
    let op = op_named(caller, "kde.power_set")?;
    let op_args = json!({ "profile": profile });
    crate::ops::check(op, &op_args, caller.side.by())?;

    let dev = caller.options.dev;
    let current = read_cmd_output(dev, "powerprofilesctl", &["get"])
        .ok()
        .map(|s| s.trim().to_string());
    if let Ok(list_raw) = read_cmd_output(dev, "powerprofilesctl", &["list"]) {
        let avail = parse_power_profiles(&list_raw);
        if !avail.is_empty() && !avail.iter().any(|p| p == profile) {
            return Err(refused(format!(
                "Power profile `{profile}` is not supported on this computer. Available: {}.",
                avail.join(", ")
            )));
        }
    }
    let text = format!(
        "Change power profile on {}:\nBefore: {}\nAfter: {profile}\nCommand: {}",
        crate::mcp::system(),
        current.as_deref().unwrap_or("(unknown)"),
        user_cmd("powerprofilesctl", &["set".to_string(), profile.to_string()])
    );
    let plan = Plan {
        op,
        args: op_args,
        question: Some(question(text, "Switch power profile", "Keep current profile")?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let (answer, confirmed) = run_confirmed(caller, "kde_power_set", &plan)?;
    let mut doc = Doc::new();
    doc.line(format!("Power profile switched to `{profile}`."));
    let said = confirmed_words(confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    let mut out = answer;
    if let Some(m) = out.as_object_mut() {
        m.insert("before".to_string(), json!(current));
        m.insert("confirmed_by".to_string(), json!(confirmed_name(confirmed)));
    }
    reply(doc, out)
}
