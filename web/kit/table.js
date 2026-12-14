// A table of the Installed page kind.
//
// table(columns, rows, { label, chosen, onChoose })
// columns are { name, width, hidden on a phone }; rows are arrays of cells, or
// { cells, key }. `chosen` is the row's index or the words of its first cell.

import { el } from "./dom.js";

function words(cell) {
  if (cell === null || cell === undefined) return "";
  if (cell instanceof Node) return cell.textContent || "";
  return String(cell);
}

export function table(columns, rows, { label, chosen, onChoose } = {}) {
  // A wide table scrolls inside its frame, so the frame can be reached by keyboard.
  const box = el("div", { class: "tw", tabindex: "0", role: "region", "aria-label": label || "Table" });
  const node = el("table", { class: "t" });
  if (label) node.setAttribute("aria-label", label);

  const head = el("tr");
  for (const column of columns || []) {
    const words = typeof column === "string" ? column : column.name || "";
    const hidden = typeof column === "object" && column.hidden;
    const width = typeof column === "object" && column.width ? `width:${column.width}` : undefined;
    head.append(el("th", { scope: "col", class: hidden ? "hp" : "", style: width }, words));
  }
  node.append(el("thead", {}, head));

  const body = el("tbody");
  (rows || []).forEach((row, index) => {
    const cells = Array.isArray(row) ? row : row && Array.isArray(row.cells) ? row.cells : [];
    const key = row && !Array.isArray(row) && row.key !== undefined ? row.key : words(cells[0]);
    const isChosen = chosen === index || (typeof chosen === "string" && chosen === key) || (row && !Array.isArray(row) && row.chosen);
    const tr = el("tr", { class: isChosen ? "sel" : "" });

    cells.forEach((cell, columnIndex) => {
      const column = (columns || [])[columnIndex];
      const hidden = column && typeof column === "object" && column.hidden;
      if (columnIndex === 0) {
        if (onChoose) {
          const press = el("button", { type: "button", "aria-pressed": isChosen ? "true" : "false" }, cell);
          press.addEventListener("click", () => onChoose(index, row));
          tr.append(el("th", { scope: "row" }, press));
        } else {
          tr.append(el("th", { scope: "row" }, cell));
        }
      } else {
        tr.append(el("td", { class: hidden ? "hp" : "" }, cell));
      }
    });

    body.append(tr);
  });
  node.append(body);
  box.append(node);
  return box;
}
