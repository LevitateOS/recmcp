//! Strangers' text: what a recipe, an upstream, a file or a command says.

/// The text as it may go to an agent or a page: without escape sequences,
/// control characters, direction marks and characters without width, and cut
/// at `limit` bytes with a word about how much was cut.
///
/// Not built yet (brief 3). Until then none of the text comes through, so that
/// nothing uncleaned is taken for clean.
pub fn clean(text: &str, _limit: usize) -> String {
    format!(
        "[{} bytes not shown: cleaning text is not built yet]",
        text.len()
    )
}
