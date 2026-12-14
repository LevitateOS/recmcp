//! The files of the pages: plain ES modules, compiled into the program.
//!
//! A path is an address from `/`, as `/kit/dom.js`, and the modules import one
//! another by it. The files under `/pages/` are the pages. The shared files
//! reach what is different in each program through three modules that every
//! program brings itself: `/api.js` (asking and changing), `/kit/frame.js`
//! (moving between pages) and `/kit/shell.js` (where software can be, and the
//! words for it). Their exports are the same everywhere.

/// A file: its address and its bytes. The builder finds embedded files by
/// reading this source, so each `include_bytes!` is one plain string on one
/// line.
pub type File = (&'static str, &'static [u8]);

/// The same in every program, and served by recweb at these addresses.
#[rustfmt::skip]
pub static SHARED: &[File] = &[
    ("/style.css", include_bytes!("../web/style.css")),
    ("/kit/dom.js", include_bytes!("../web/kit/dom.js")),
    ("/kit/panel.js", include_bytes!("../web/kit/panel.js")),
    ("/kit/table.js", include_bytes!("../web/kit/table.js")),
    ("/kit/steps.js", include_bytes!("../web/kit/steps.js")),
    ("/kit/before.js", include_bytes!("../web/kit/before.js")),
    ("/kit/words.js", include_bytes!("../web/kit/words.js")),
    ("/kit/run.js", include_bytes!("../web/kit/run.js")),
    ("/pages/browse.js", include_bytes!("../web/pages/browse.js")),
    ("/pages/program.js", include_bytes!("../web/pages/program.js")),
    ("/pages/installed.js", include_bytes!("../web/pages/installed.js")),
    ("/pages/storage.js", include_bytes!("../web/pages/storage.js")),
    ("/pages/sources.js", include_bytes!("../web/pages/sources.js")),
    ("/pages/run.js", include_bytes!("../web/pages/run.js")),
];

/// What the view in a chat has beside them. A file of the same address in
/// [`crate::Surface::files`] takes its place.
#[rustfmt::skip]
pub static VIEW: &[File] = &[
    ("/index.html", include_bytes!("../web/index.html")),
    ("/app.js", include_bytes!("../web/app.js")),
    ("/api.js", include_bytes!("../web/api.js")),
    ("/host.js", include_bytes!("../web/host.js")),
    ("/kit/frame.js", include_bytes!("../web/kit/frame.js")),
    ("/kit/shell.js", include_bytes!("../web/kit/shell.js")),
];
