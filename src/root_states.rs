//! Explicit two-root states emitted by `recab status --json`
//! (`booted_state` and `other_state`; see `tools/recab/docs/states.md`).
//! Shared by `recmcp` and `recweb` so every reader agrees on every state.

use serde_json::Value;

/// The root currently running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootedRoot {
    Restarting,
    Starting,
    HeldBack,
    NotKept,
    Unknown,
    Kept,
}

/// The other (spare) root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtherRoot {
    BeingWritten,
    CopyCutOff,
    ChangeCutOff,
    CannotStart,
    ShouldNotStart,
    DidNotStart,
    NotComparable,
    BothChanged,
    Ahead,
    Behind,
    SameNotChecked,
    Same,
}

/// Parse `(booted_state, other_state)` from a `recab status --json` object.
/// Returns `None` if either field is missing or holds an unknown word.
pub fn read_root_states(status: &Value) -> Option<(BootedRoot, OtherRoot)> {
    let booted = match status.get("booted_state").and_then(Value::as_str)? {
        "restarting" => BootedRoot::Restarting,
        "starting" => BootedRoot::Starting,
        "held_back" => BootedRoot::HeldBack,
        "not_kept" => BootedRoot::NotKept,
        "unknown" => BootedRoot::Unknown,
        "kept" => BootedRoot::Kept,
        _ => return None,
    };
    let other = match status.get("other_state").and_then(Value::as_str)? {
        "being_written" => OtherRoot::BeingWritten,
        "copy_cut_off" => OtherRoot::CopyCutOff,
        "change_cut_off" => OtherRoot::ChangeCutOff,
        "cannot_start" => OtherRoot::CannotStart,
        "should_not_start" => OtherRoot::ShouldNotStart,
        "did_not_start" => OtherRoot::DidNotStart,
        "not_comparable" => OtherRoot::NotComparable,
        "both_changed" => OtherRoot::BothChanged,
        "ahead" => OtherRoot::Ahead,
        "behind" => OtherRoot::Behind,
        "same_not_checked" => OtherRoot::SameNotChecked,
        "same" => OtherRoot::Same,
        _ => return None,
    };
    Some((booted, other))
}
