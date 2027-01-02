//! Agent Page Standard 0.1 tools for `reclogin` (feature `system`).
//!
//! - `login_page_guide`: read-only, returns the complete design guide naming `login_page_*`.
//! - `login_page_get`: read-only, returns live HTML/CSS, versions, images, pages, or a preview.
//! - `login_page_preview`: non-destructive, validates HTML/CSS (or atomic edits / version)
//!   via `reclogin-page preview --json`, stores a private 24h preview, and returns an inline
//!   `image/png` MCP content block (never base64 inside `structuredContent` or `text`).
//! - `login_page_publish`: asks the person (H27), then publishes the exact preview via
//!   `recmcp root-helper` (H8, H25).
//! - `login_page_remove`: destructive, asks the person, then archives and removes the live
//!   page via `recmcp root-helper` (H26).

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde_json::{json, Value};

use super::change::{ask_and_do, may};
use super::{args, bad, failed, reply, reply_with_images, Caller, Doc, ImageBlock, Out};
use crate::ask::Stop;
use crate::mcp;
use crate::ops::login_page;

pub(crate) fn offered() -> bool {
    static THERE: OnceLock<bool> = OnceLock::new();
    *THERE.get_or_init(login_page::available)
}

fn preview_dir() -> Result<PathBuf, Stop> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(xdg).join("reclogin/previews"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(home).join(".local/state/reclogin/previews"));
    }
    Err(failed(
        "Cannot determine private preview directory (neither XDG_STATE_HOME nor HOME is set).",
    ))
}

fn run_cli(caller: &Caller, argv: &[String]) -> Result<(bool, Value), Stop> {
    use std::io::Read as _;
    use std::time::{Duration, Instant};
    const MAX_STDOUT: u64 = 2 * 1024 * 1024;
    const MAX_STDERR: u64 = 256 * 1024;
    const TIMEOUT: Duration = Duration::from_secs(30);

    let bin = login_page::binary(caller.options.dev);
    let mut child = Command::new(&bin)
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(format!("Could not run `{}`: {e}", bin.display())))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stdout_pipe {
            let _ = p.take(MAX_STDOUT).read_to_end(&mut buf);
        }
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe {
            let _ = p.take(MAX_STDERR).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Ok((
                    false,
                    json!({
                        "status": "try_again_later",
                        "errors": {
                            "reclogin_page": format!(
                                "reclogin-page did not finish within {}s and was stopped",
                                TIMEOUT.as_secs()
                            )
                        }
                    }),
                ));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err(failed(format!("Could not wait for `{}`: {e}", bin.display())));
            }
        }
    };
    let stdout_bytes = out_reader.join().unwrap_or_default();
    let stderr_bytes = err_reader.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout_bytes);
    let parsed: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|_| {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        json!({
            "status": "try_again_later",
            "errors": {
                "reclogin_page": format!(
                    "Unexpected output from reclogin-page (exit {}): {}{}",
                    status.code().unwrap_or(-1),
                    stdout.trim(),
                    if stderr.trim().is_empty() { String::new() } else { format!(" ({})", stderr.trim()) }
                )
            }
        })
    });
    Ok((status.success(), parsed))
}

fn check_target(raw: &str) -> Result<&'static str, Stop> {
    match raw {
        "me" => Ok("me"),
        "system" => Ok("system"),
        _ => Err(bad("`target` must be `me` or `system`.")),
    }
}

pub(super) fn login_page_guide(arguments: &Value, caller: &Caller) -> Out {
    let given = args(arguments, "login_page_guide", &["target"])?;
    let target = check_target(given.text("target")?.unwrap_or("me"))?;
    let mut argv = vec![
        "guide".to_string(),
        "--mcp-names".to_string(),
        "recmcp".to_string(),
        "--target".to_string(),
        target.to_string(),
        "--json".to_string(),
    ];
    if caller.options.dev {
        if let Some(bdir) = crate::reclogin_brand_dir() {
            argv.extend(["--brand-dir".to_string(), bdir.to_string_lossy().into_owned()]);
        }
    }
    let (_, val) = run_cli(caller, &argv)?;
    let mut doc = Doc::new();
    doc.line(val["guide"].as_str().unwrap_or("Guide unavailable."));
    reply(doc, val)
}

pub(super) fn login_page_get(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "login_page_get",
        &["target", "what", "preview_id", "version_id"],
    )?;
    let target = check_target(given.text("target")?.unwrap_or("me"))?;
    let what = given.text("what")?.unwrap_or("page");
    let argv = match what {
        "pages" => vec!["list".to_string(), "--json".to_string()],
        "images" => {
            let mut v = vec![
                "images".to_string(),
                "--target".to_string(),
                target.to_string(),
                "--json".to_string(),
            ];
            if caller.options.dev {
                if let Some(bdir) = crate::reclogin_brand_dir() {
                    v.extend(["--brand-dir".to_string(), bdir.to_string_lossy().into_owned()]);
                }
            }
            v
        }
        "page" | "versions" => {
            let mut v = vec![
                "get".to_string(),
                "--target".to_string(),
                target.to_string(),
                "--json".to_string(),
            ];
            if caller.options.dev {
                if let Some(bdir) = crate::reclogin_brand_dir() {
                    v.extend(["--brand-dir".to_string(), bdir.to_string_lossy().into_owned()]);
                }
            }
            if let Some(pid) = given.text("preview_id")? {
                let pdir = preview_dir()?;
                v.extend([
                    "--preview".to_string(),
                    pid.to_string(),
                    "--preview-dir".to_string(),
                    pdir.to_string_lossy().into_owned(),
                ]);
            } else if let Some(vid) = given.text("version_id")? {
                v.extend(["--version".to_string(), vid.to_string()]);
            }
            v
        }
        _ => return Err(bad("`what` must be `page`, `versions`, `images`, or `pages`.")),
    };
    let (ok, val) = run_cli(caller, &argv)?;
    let mut doc = Doc::new();
    doc.line(if ok {
        format!("Login page ({target}) read.")
    } else {
        "Could not read login page.".to_string()
    });
    if !ok || val["status"] != "ok" {
        return Err(Stop::Answered(Box::new(super::Reply {
            text: doc.finish(),
            structured: val,
            images: Vec::new(),
        })));
    }
    reply(doc, val)
}

pub(super) fn login_page_preview(arguments: &Value, caller: &Caller) -> Out {
    let given = args(
        arguments,
        "login_page_preview",
        &[
            "target",
            "html",
            "css",
            "edits",
            "version_id",
            "disclosure",
            "state",
            "size",
        ],
    )?;
    let target = check_target(given.text("target")?.unwrap_or("me"))?;
    let pdir = preview_dir()?;
    let tmp_base = pdir.join(".tmp");
    fs::create_dir_all(&tmp_base)
        .map_err(|e| failed(format!("Could not create preview temp folder: {e}")))?;
    let stamp = format!("{}-{}", std::process::id(), now_nanos());
    let work = tmp_base.join(stamp);
    fs::create_dir_all(&work)
        .map_err(|e| failed(format!("Could not create preview work folder: {e}")))?;

    let result = (|| -> Out {
        let mut argv = vec![
            "preview".to_string(),
            "--target".to_string(),
            target.to_string(),
            "--preview-dir".to_string(),
            pdir.to_string_lossy().into_owned(),
            "--json".to_string(),
        ];
        if let Some(size) = given.text("size")? {
            argv.extend(["--size".to_string(), size.to_string()]);
        }
        if let Some(state) = given.text("state")? {
            argv.extend(["--preset".to_string(), state.to_string()]);
        }
        if caller.options.dev {
            if let Some(bdir) = crate::reclogin_brand_dir() {
                argv.extend(["--brand-dir".to_string(), bdir.to_string_lossy().into_owned()]);
            }
        }
        if let Some(disc) = given.text("disclosure")? {
            argv.extend(["--disclosure".to_string(), disc.to_string()]);
        }
        if let Some(edits) = given.0.get("edits").filter(|v| !v.is_null()) {
            let ef = work.join("edits.json");
            let mut f = fs::File::create(&ef)
                .map_err(|e| failed(format!("Could not write edits file: {e}")))?;
            f.write_all(edits.to_string().as_bytes())
                .map_err(|e| failed(format!("Could not write edits file: {e}")))?;
            argv.extend(["--edits".to_string(), ef.to_string_lossy().into_owned()]);
        } else if let Some(vid) = given.text("version_id")? {
            argv.extend(["--version".to_string(), vid.to_string()]);
        } else {
            let html = given.need("html")?;
            let css = given.need("css")?;
            let hf = work.join("page.html");
            let cf = work.join("page.css");
            fs::write(&hf, html)
                .map_err(|e| failed(format!("Could not write page.html: {e}")))?;
            fs::write(&cf, css)
                .map_err(|e| failed(format!("Could not write page.css: {e}")))?;
            argv.extend([
                "--html".to_string(),
                hf.to_string_lossy().into_owned(),
                "--css".to_string(),
                cf.to_string_lossy().into_owned(),
            ]);
        }

        let (ok, val) = run_cli(caller, &argv)?;
        let mut doc = Doc::new();
        if !ok || val["status"] != "ok" {
            let html_n = val["html_errors"].as_array().map_or(0, Vec::len);
            let css_n = val["css_errors"].as_array().map_or(0, Vec::len);
            if html_n == 0 && css_n == 0 {
                let req_err = val["errors"]
                    .as_object()
                    .and_then(|m| m.values().next())
                    .and_then(Value::as_str)
                    .unwrap_or("Preview failed.");
                doc.line(format!("Agent Page preview refused: {req_err}"));
            } else {
                doc.line(format!(
                    "Agent Page preview refused ({html_n} HTML error(s), {css_n} CSS/layout error(s)). Fix every reported problem and preview again."
                ));
            }
            return Err(Stop::Answered(Box::new(super::Reply {
                text: doc.finish(),
                structured: val,
                images: Vec::new(),
            })));
        }

        let preview_id = val["preview_id"].as_str().unwrap_or("");
        doc.line(format!(
            "Preview {preview_id} created for `{target}`. Show it to the person and ask before calling `login_page_publish`."
        ));
        let mut images = Vec::new();
        if let Some(png_path) = val["preview_png"].as_str() {
            if let Ok(bytes) = fs::read(png_path) {
                images.push(ImageBlock {
                    mime_type: "image/png".to_string(),
                    data_base64: encode_base64(&bytes),
                });
            }
        }
        reply_with_images(doc, val, images)
    })();

    let _ = fs::remove_dir_all(&work);
    result
}

pub(super) fn login_page_publish(arguments: &Value, caller: &Caller) -> Out {
    let given = args(arguments, "login_page_publish", &["target", "preview_id"])?;
    let target = check_target(given.text("target")?.unwrap_or("me"))?;
    let preview_id = given.need("preview_id")?;
    let pdir = preview_dir()?;
    let change = json!({
        "target": target,
        "preview_id": preview_id,
        "preview_dir": pdir.to_string_lossy(),
    });
    let plan = may(caller, "login_page.publish", change)?;
    let told = format!(
        "Publish login Agent Page preview `{preview_id}` to `{target}` on {}.\nThe previous live page (if any) will be kept in version history. Press F1 on the login screen at any time to fall back to the built-in screen.",
        mcp::system()
    );
    let (answer, _confirmed) = ask_and_do(
        caller,
        "login_page_publish",
        plan,
        told,
        "Publish login page",
        "Do not publish",
    )?;
    let mut doc = Doc::new();
    doc.line(format!("Published login Agent Page `{preview_id}` to `{target}`."));
    reply(doc, answer)
}

pub(super) fn login_page_remove(arguments: &Value, caller: &Caller) -> Out {
    let given = args(arguments, "login_page_remove", &["target", "confirm"])?;
    let target = check_target(given.text("target")?.unwrap_or("me"))?;
    if !given.flag("confirm")? {
        return Err(bad("Pass `confirm: true` to archive and remove the live login page."));
    }
    let change = json!({ "target": target });
    let plan = may(caller, "login_page.remove", change)?;
    let told = format!(
        "Remove the active login Agent Page for `{target}` on {} and restore the built-in login screen.\nThe removed page is archived in version history.",
        mcp::system()
    );
    let (answer, _confirmed) = ask_and_do(
        caller,
        "login_page_remove",
        plan,
        told,
        "Remove login page",
        "Keep it",
    )?;
    let mut doc = Doc::new();
    doc.line(format!(
        "Removed login Agent Page for `{target}` and restored the built-in screen."
    ));
    reply(doc, answer)
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

/// Minimal RFC 4648 standard base64 encoder (zero extra dependencies).
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
