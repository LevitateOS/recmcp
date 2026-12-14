// The frame, as the pages know it: the same names as recweb's, without
// addresses, because a view has none. The frame itself is app.js, which owns
// the bar and the page; it hands these names their work when it starts
// (`attach`), so that no page needs app.js and no circle of imports comes.

let frame = {};

// app.js: the functions behind the names below.
export function attach(handlers) {
  frame = handlers || {};
}

// Open a page, as "/program/ripgrep".
export function go(path) {
  return frame.go ? frame.go(path) : Promise.resolve();
}

// Read the open page again.
export function readAgain(auto) {
  return frame.readAgain ? frame.readAgain(auto) : Promise.resolve();
}

// What the bar marks as open: the page of what a run changed.
export function setRail(path) {
  if (frame.setRail) frame.setRail(path);
}

// The number beside a page in the bar.
export function setBadge(path, count) {
  if (frame.setBadge) frame.setBadge(path, count);
}

// What is read and when.
export function setStatus(text) {
  if (frame.setStatus) frame.setStatus(text);
}

// A line that goes away again.
export function flash(text) {
  if (frame.flash) frame.flash(text);
}

// There is no administrator here.
export const adminIsOn = () => false;
