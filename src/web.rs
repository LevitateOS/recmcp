//! The files of the pages: plain ES modules, compiled into the program.
//!
//! A path is an address from `/`, as `/kit/dom.js`, and the modules import one
//! another by it. The files under `/pages/` are the pages. The shared files
//! reach what is different in each program through three modules that every
//! program brings itself: `/api.js` (asking and changing), `/kit/frame.js`
//! (moving between pages) and `/kit/shell.js` (where software can be, and the
//! words for it). Their exports are the same everywhere.
//!
//! [`document`] puts them all into the one HTML document a host shows.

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
#[cfg(not(feature = "system"))]
#[rustfmt::skip]
pub static VIEW: &[File] = &[
    ("/index.html", include_bytes!("../web/index.html")),
    ("/app.js", include_bytes!("../web/app.js")),
    ("/api.js", include_bytes!("../web/api.js")),
    ("/host.js", include_bytes!("../web/host.js")),
    ("/kit/frame.js", include_bytes!("../web/kit/frame.js")),
    ("/kit/shell.js", include_bytes!("../web/kit/shell.js")),
    ("/pages/overview.js", include_bytes!("../web/pages/overview.js")),
    ("/pages/files.js", include_bytes!("../web/pages/files.js")),
    ("/pages/processes.js", include_bytes!("../web/pages/processes.js")),
    ("/pages/image.js", include_bytes!("../web/pages/image.js")),
];

/// The same on a full system, without the pages that only a container has
/// (files, processes and the new image), and with its own overview.
#[cfg(feature = "system")]
#[rustfmt::skip]
pub static VIEW: &[File] = &[
    ("/index.html", include_bytes!("../web/index.html")),
    ("/app.js", include_bytes!("../web/app.js")),
    ("/api.js", include_bytes!("../web/api.js")),
    ("/host.js", include_bytes!("../web/host.js")),
    ("/kit/frame.js", include_bytes!("../web/kit/frame.js")),
    ("/kit/shell.js", include_bytes!("../web/kit/shell.js")),
    ("/pages/overview.js", include_bytes!("../web/system/overview.js")),
];

include!("web_join.rs");

/// The default pages, validated and joined when this program was built.
const DEFAULT_DOCUMENT: &str =
    include_str!(concat!(env!("OUT_DIR"), "/default_pages.html"));

/// The one document of the pages in a chat. Every module becomes a function
/// that returns its exports, in the order of who needs whom; the styles and the
/// script are inside, and the document names no address outside itself. A file
/// of the program's own ([`crate::Surface::files`]) replaces the library's of
/// the same address. Any form of `import` or `export` that these files do not
/// use, a circle, a dynamic `import()` or a name that is not exported is an
/// error that says which file and line.
pub fn document(surface: &crate::Surface) -> Result<String, String> {
    if surface.files.is_empty() {
        return Ok(DEFAULT_DOCUMENT.to_owned());
    }
    let mut files: BTreeMap<&str, &[u8]> = BTreeMap::new();
    for (path, bytes) in SHARED.iter().chain(VIEW).chain(surface.files) {
        files.insert(path, bytes);
    }
    bundle(&files)
}
