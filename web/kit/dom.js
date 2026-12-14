// Elements made of text nodes. innerHTML is not used anywhere.
//
// el("button", { class: "b", onPress }, "Update")
// Attributes whose names start with "on" are listeners; strings become text.
// A "style" object sets properties, a "style" string is the attribute, and a
// boolean on a property of the element (`hidden`, `disabled`) sets it.

const NS = "http://www.w3.org/2000/svg";
const SVG = new Set([
  "svg",
  "g",
  "path",
  "rect",
  "circle",
  "ellipse",
  "line",
  "polyline",
  "polygon",
  "text",
  "defs",
  "use",
  "title",
]);

function eventName(attribute) {
  const suffix = attribute.slice(2).toLowerCase();
  return suffix === "press" ? "click" : suffix;
}

// Add any mix of nodes, strings and nested arrays to `parent`.
export function add(parent, ...children) {
  for (const child of children) {
    if (child === null || child === undefined || child === false || child === true) continue;
    if (Array.isArray(child)) {
      add(parent, ...child);
    } else if (child instanceof Node) {
      parent.append(child);
    } else {
      parent.append(document.createTextNode(String(child)));
    }
  }
  return parent;
}

export function el(tag, attributes, ...children) {
  const node = SVG.has(tag) ? document.createElementNS(NS, tag) : document.createElement(tag);
  if (attributes && typeof attributes === "object") {
    for (const [name, value] of Object.entries(attributes)) {
      if (value === undefined || value === null) continue;
      if (name === "class") {
        node.setAttribute("class", String(value));
      } else if (name === "style" && value && typeof value === "object") {
        Object.assign(node.style, value);
      } else if (name.startsWith("on") && typeof value === "function") {
        node.addEventListener(eventName(name), value);
      } else if (typeof value === "boolean" && name in node) {
        node[name] = value;
      } else if (typeof value === "boolean") {
        node.setAttribute(name, value ? "true" : "false");
      } else {
        node.setAttribute(name, value === true ? "" : String(value));
      }
    }
  }
  add(node, children);
  return node;
}

// A question over the page: Tab stays inside it, Escape runs `onEscape`, and
// closing it gives the focus back to where it was.
export function modal(veil, { onEscape } = {}) {
  const previous = document.activeElement;
  const focusable = () =>
    Array.from(
      veil.querySelectorAll(
        'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    ).filter((node) => node.getClientRects().length > 0);

  const onKey = (event) => {
    if (event.key === "Escape" && onEscape) {
      event.preventDefault();
      onEscape();
      return;
    }
    if (event.key !== "Tab") return;
    const items = focusable();
    if (!items.length) {
      event.preventDefault();
      return;
    }
    const first = items[0];
    const last = items[items.length - 1];
    if (event.shiftKey && (document.activeElement === first || !veil.contains(document.activeElement))) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  document.addEventListener("keydown", onKey, true);
  return {
    focus(container) {
      const items = focusable();
      (items[0] || container || veil).focus();
    },
    close() {
      document.removeEventListener("keydown", onKey, true);
      if (previous && typeof previous.focus === "function" && previous.isConnected) {
        previous.focus();
      }
    },
  };
}
