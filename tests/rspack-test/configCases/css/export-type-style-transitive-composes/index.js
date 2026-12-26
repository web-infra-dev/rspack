import { a } from "./a.module.css";
import { eo } from "./exports-only.module.css";

const getStyles = () =>
  Array.from(document.getElementsByTagName("style")).map((s) => s.textContent);

it("should inject only transitively composed exportType style dependencies while keeping class exports inlined", () => {
  const classes = a.split(" ");
  expect(classes).toHaveLength(3);
  expect(classes[0]).toContain("a");
  expect(classes[1]).toContain("base");
  expect(classes[2]).toContain("usedStyle");

  const usedStyles = getStyles().filter((css) => css.includes("color: orange"));
  expect(usedStyles).toHaveLength(1);

  const unreferencedStyles = getStyles().filter(
    (css) => css.includes(".global-in-c") || css.includes("color: green"),
  );
  expect(unreferencedStyles).toHaveLength(0);

  if (__STATS_I__ === 0) {
    const aFactory = String(
      __webpack_modules__[require.resolveWeak("./a.module.css")],
    );
    expect(aFactory).toMatch(
      /(?:__webpack_require__|__rspack_context\.r)\("\.\/used-style\.module\.css"\)/,
    );
    expect(aFactory).not.toContain("./c.module.css");
    expect(aFactory).not.toContain("./b.module.css");
  }
});

it("should statically inline class exports without injecting styles when an exportsOnly module composes an exportType style module", () => {
  const classes = eo.split(" ");
  expect(classes).toHaveLength(2);
  expect(classes[0]).toContain("eo");
  expect(classes[1]).toContain("eoStyle");

  const eoStyles = getStyles().filter((css) => css.includes("color: teal"));
  expect(eoStyles).toHaveLength(0);

  if (__STATS_I__ === 0) {
    const eoFactory = String(
      __webpack_modules__[require.resolveWeak("./exports-only.module.css")],
    );
    expect(eoFactory).not.toContain("./eo-style.module.css");
  }
});
