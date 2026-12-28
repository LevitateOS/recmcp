//! `reclogin-page` operations for `recmcp root-helper` (feature `system`).
//!
//! Only `login_page.publish` and `login_page.remove` run as root through the
//! helper; guide, get, and preview run unprivileged as the calling account.
//! When `helper.rs` dispatches `login_page.publish` or `login_page.remove`, it
//! resolves the authenticated caller's username and home directory from
//! `getpwuid_r(uid)` (never trusting a caller-supplied username) and verifies
//! that `preview_dir` lies strictly inside the caller's home directory before
//! invoking `reclogin-page`.

use std::path::{Path, PathBuf};

use crate::ops::{
    bad_request, tool, Answer, Argument, Call, Context, Kind, Op, Prepared, Read, Single, Who,
    READ_LIMIT,
};
use crate::wire::Failure;

pub static OPS: &[Op] = &[
    Op {
        name: "login_page.publish",
        arguments: &[
            Argument::new("target", TARGET),
            Argument::new("preview_id", ID),
            Argument::new("preview_dir", PATH),
        ],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
    Op {
        name: "login_page.remove",
        arguments: &[Argument::new("target", TARGET)],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
];

const TARGET: Kind = Kind::Other(check_target);
const ID: Kind = Kind::Other(check_id);
const PATH: Kind = Kind::Other(check_path);

/// Resolve the `reclogin-page` program path (honouring `RECLOGIN_PAGE_BIN` under `--dev`).
pub(crate) fn binary(dev: bool) -> PathBuf {
    if dev {
        if let Some(p) = crate::reclogin_page_stand_in() {
            return p.to_path_buf();
        }
    }
    PathBuf::from(tool("reclogin-page"))
}

/// Whether `reclogin-page` is installed on this system (or overridden in `--dev`).
pub(crate) fn available() -> bool {
    if let Some(p) = crate::reclogin_page_stand_in() {
        return p.is_file();
    }
    Path::new(&tool("reclogin-page")).is_file()
}

/// Resolve `(username, home_dir)` for an authenticated numeric UID.
pub(crate) fn caller_account(uid: u32) -> Result<(String, PathBuf), Failure> {
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut res: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut res) };
    if rc != 0 || res.is_null() {
        return Err(bad_request(format!("cannot resolve account for uid {uid}")));
    }
    let name = unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) }
        .to_string_lossy()
        .to_string();
    let home = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) }
        .to_string_lossy()
        .to_string();
    Ok((name, PathBuf::from(home)))
}

/// Rewrite caller-facing `args` inside `recmcp root-helper` so `target == "me"`
/// becomes `user:<authenticated_caller>` and `preview_dir` is verified to
/// reside strictly inside the caller's home directory.
pub(crate) fn bind_caller(
    op_name: &str,
    args: &serde_json::Value,
    uid: u32,
) -> Result<serde_json::Value, Failure> {
    if op_name != "login_page.publish" && op_name != "login_page.remove" {
        return Ok(args.clone());
    }
    let (user, home) = caller_account(uid)?;
    let mut next = args.clone();
    let obj = next
        .as_object_mut()
        .ok_or_else(|| bad_request("arguments must be a JSON object"))?;
    let target = obj
        .get("target")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    match target {
        "me" => {
            obj.insert(
                "target".to_string(),
                serde_json::Value::String(format!("user:{user}")),
            );
        }
        "system" => {}
        _ => return Err(bad_request("`target` must be `me` or `system`.")),
    }
    if op_name == "login_page.publish" {
        let raw_dir = obj
            .get("preview_dir")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| bad_request("`preview_dir` is required."))?;
        let canon_home = std::fs::canonicalize(&home)
            .map_err(|_| bad_request("caller home directory does not exist"))?;
        let canon_dir = std::fs::canonicalize(raw_dir)
            .map_err(|_| bad_request("`preview_dir` does not exist"))?;
        if !canon_dir.starts_with(&canon_home) {
            return Err(bad_request(
                "`preview_dir` must lie inside the calling account's home directory.",
            ));
        }
        obj.insert(
            "preview_dir".to_string(),
            serde_json::Value::String(canon_dir.to_string_lossy().into_owned()),
        );
    }
    Ok(next)
}

fn check_target(
    _: &Op,
    _: &Argument,
    value: &serde_json::Value,
) -> Result<serde_json::Value, Failure> {
    let Some(s) = value.as_str() else {
        return Err(bad_request("`target` must be `me` or `system`."));
    };
    if s == "me" || s == "system" {
        return Ok(value.clone());
    }
    if let Some(u) = s.strip_prefix("user:") {
        if !u.is_empty()
            && u.len() <= 64
            && !u.starts_with('-')
            && !u.starts_with('.')
            && u.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        {
            return Ok(value.clone());
        }
    }
    Err(bad_request("`target` must be `me` or `system`."))
}

fn check_id(
    _: &Op,
    _: &Argument,
    value: &serde_json::Value,
) -> Result<serde_json::Value, Failure> {
    let Some(s) = value.as_str() else {
        return Err(bad_request("`preview_id` must be text."));
    };
    if s.len() >= 4
        && s.len() <= 64
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Ok(value.clone());
    }
    Err(bad_request("`preview_id` is not a valid preview identifier."))
}

fn check_path(
    _: &Op,
    _: &Argument,
    value: &serde_json::Value,
) -> Result<serde_json::Value, Failure> {
    let Some(s) = value.as_str() else {
        return Err(bad_request("`preview_dir` must be an absolute path."));
    };
    if !s.starts_with('/') || s.len() > 4096 || s.contains('\0') || s.contains("..") {
        return Err(bad_request("`preview_dir` must be a clean absolute path."));
    }
    Ok(value.clone())
}

fn build(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let target = call.text("target").unwrap_or("me");
    let program = binary(context.dev).to_string_lossy().into_owned();
    let mut command = vec![program];
    match call.name() {
        "login_page.publish" => {
            let preview_id = call.text("preview_id").unwrap_or_default();
            let preview_dir = call.text("preview_dir").unwrap_or_default();
            command.extend([
                "publish".to_string(),
                "--target".to_string(),
                target.to_string(),
                "--preview".to_string(),
                preview_id.to_string(),
                "--preview-dir".to_string(),
                preview_dir.to_string(),
                "--json".to_string(),
            ]);
        }
        _ => {
            command.extend([
                "remove".to_string(),
                "--confirm".to_string(),
                "--target".to_string(),
                target.to_string(),
                "--json".to_string(),
            ]);
        }
    }
    Ok(Prepared::Read(Read::one(
        Single::JsonOrText,
        command,
        READ_LIMIT,
    )))
}
