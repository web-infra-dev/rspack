import { a } from "./a.module.css";
import { eo } from "./exports-only.module.css";
import "./plain-icss-parent.css";
import "./plain-icss-eo-parent.css";

const getStyles = () =>
  Array.from(document.getElementsByTagName("style")).map((s) => s.textContent);

const getLinkedCss = () =>
  Array.from(document.getElementsByTagName("link"))
    .map((l) => l.sheet.css)
    .join("\n");

it("should inject transitive exportType style dependencies while keeping class exports inlined", () => {
  const classes = a.split(" ");
  expect(classes).toHaveLength(2);
  expect(classes[0]).toContain("a");
  expect(classes[1]).toContain("base");

  const cStyles = getStyles().filter(
    (css) => css.includes(".global-in-c") && css.includes("color: green"),
  );
  expect(cStyles).toHaveLength(1);

  if (__STATS_I__ === 0) {
    const aFactory = String(
      __webpack_modules__[require.resolveWeak("./a.module.css")],
    );
    expect(aFactory).toMatch(
      /(?:__webpack_require__|__rspack_context\.r)\("\.\/c\.module\.css"\)/,
    );
    expect(aFactory).not.toContain("./b.module.css");
  }
});

it("should retain runtime require when an exportsOnly module composes an exportType style module", () => {
  const classes = eo.split(" ");
  expect(classes).toHaveLength(2);
  expect(classes[0]).toContain("eo");
  expect(classes[1]).toContain("eoStyle");

  const eoStyles = getStyles().filter((css) => css.includes("color: teal"));
  expect(eoStyles).toHaveLength(1);
});

it("should emit JS for bare plain CSS imports that transitively reach exportType style via ICSS", () => {
  const leafStyles = getStyles().filter(
    (css) => css.includes(".plain-icss-leaf") && css.includes("color: indigo"),
  );
  expect(leafStyles).toHaveLength(1);

  const linkedCss = getLinkedCss();
  const midIndex = linkedCss.indexOf("color: coral");
  const parentIndex = linkedCss.indexOf("color: maroon");
  expect(midIndex).toBeGreaterThanOrEqual(0);
  expect(midIndex).toBeLessThan(parentIndex);

  // When the only reachable `exportType: "style"` leaf has `exportsOnly: true`
  // (even if it `@import`s a child that inherits `exportType: "style"`), it
  // does not inject styles, so the plain parent must remain CSS-only.
  expect(getStyles().filter((css) => css.includes("color: brown"))).toHaveLength(
    0,
  );
  expect(getStyles().filter((css) => css.includes("color: orange"))).toHaveLength(
    0,
  );
  expect(
    Object.keys(__webpack_modules__).some((id) =>
      id.includes("plain-icss-eo-parent.css"),
    ),
  ).toBe(false);
  const eoMidIndex = linkedCss.indexOf("color: slateblue");
  const eoParentIndex = linkedCss.indexOf("color: darkgreen");
  expect(eoMidIndex).toBeGreaterThanOrEqual(0);
  expect(eoMidIndex).toBeLessThan(eoParentIndex);
});
