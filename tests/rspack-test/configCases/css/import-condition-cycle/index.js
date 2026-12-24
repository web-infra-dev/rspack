import "./self-cycle.css";
import "./cycle-a.css";
import "./nested-entry.css";
import "./wrapper-loader.js!./loaded.css";
import "./loop-loader.js!./loop.css";

const fs = require("fs");
const path = require("path");

function countOccurrences(text, needle) {
  return text.split(needle).length - 1;
}

it("should terminate and reuse ancestor modules across conditional @import cycles", () => {
  const css = fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");

  expect(countOccurrences(css, "color: plum")).toBe(1);
  expect(countOccurrences(css, "color: tomato")).toBe(1);
  expect(countOccurrences(css, "color: steelblue")).toBe(1);
  expect(countOccurrences(css, "color: olive")).toBe(1);
  expect(countOccurrences(css, "color: teal")).toBe(1);
  expect(countOccurrences(css, "color: black")).toBe(1);

  expect(css).toMatch(
    /@media print\s*\{\s*\.cycleB\s*\{[^}]*color: steelblue[^}]*\}\s*\}/
  );
  expect(css).toMatch(
    /@media screen\s*\{\s*\.nestedA\s*\{[^}]*color: olive[^}]*\}\s*\}/
  );
  expect(css).toMatch(
    /@media screen\s*\{\s*@layer\s*\{\s*\.nestedB\s*\{[^}]*color: teal[^}]*\}\s*\}\s*\}/
  );
});

it("should distinguish loader variants on the same resource while guarding true loader cycles", () => {
  const css = fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");

  expect(countOccurrences(css, "color: rebeccapurple")).toBe(1);
  expect(countOccurrences(css, "color: darkcyan")).toBe(1);
  expect(countOccurrences(css, "color: sienna")).toBe(1);

  expect(css).toMatch(
    /@media print\s*\{\s*\.loaded\s*\{[^}]*color: darkcyan[^}]*\}\s*\}/
  );
});
