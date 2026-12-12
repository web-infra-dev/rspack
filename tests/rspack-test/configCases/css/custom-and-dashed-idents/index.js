import * as allEnabled from "./all-enabled.module.css";
import * as customOnly from "./custom-only.module.css";
import * as dashedOnly from "./dashed-only.module.css";
import * as bothDisabled from "./both-disabled.module.css";
import * as globalMode from "./global-mode.css";
import * as localTemplate from "./local-template.module.css";

const fs = require("fs");
const path = require("path");

const css = fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");

it("should scope all W3C customIdents features (including --dashed names) solely via customIdents", () => {
  expect(allEnabled).toMatchObject({
    "ae-slide": "spec-ae-slide",
    "--ae-slide-type": "spec---ae-slide-type",
    "ae-hero": "spec-ae-hero",
    "ae-group": "spec-ae-group",
    "ae-cls": "spec-ae-cls",
    "--ae-cls": "spec---ae-cls",
    "--ae-hero": "spec---ae-hero",
    "--ae-group": "spec---ae-group",
    "--ae-cls-only": "spec---ae-cls-only",
    "ae-thumbs": "spec-ae-thumbs",
    "--ae-dashed-cs": "spec---ae-dashed-cs",
    "ae-derived": "spec-ae-derived",
    "ae-sec": "spec-ae-sec",
    "ae-rev": "spec-ae-rev",
    "--ae-dashed-cnt": "spec---ae-dashed-cnt",
  });

  // Reserved and non-scoped idents must never be exported
  for (const excluded of [
    "none",
    "auto",
    "match-element",
    "normal",
    "contain",
    "nearest",
    "inherit",
    "disc",
    "decimal",
    "words",
    "list-item",
    "page",
    "pages",
    "navigation",
    "ae-layer",
    "ae-named-page",
    "ae-nice-style",
    "AeCustomFont",
    "AeFont",
    "ae-safe-top",
    "ae-checked",
    "ae-part",
    "ae-hl",
  ]) {
    expect(allEnabled).not.toHaveProperty(excluded);
  }

  for (const snippet of [
    // View Transitions L1 & L2
    "navigation: auto;",
    "types: spec-ae-slide spec---ae-slide-type;",
    "view-transition-name: spec-ae-hero;",
    "view-transition-group: spec-ae-group;",
    "view-transition-class: spec-ae-cls spec---ae-cls;",
    "view-transition-name: spec---ae-hero;",
    "view-transition-group: spec---ae-group;",
    "view-transition-class: spec---ae-cls-only;",
    "::view-transition-group(spec-ae-hero)",
    "::view-transition-group-children(spec---ae-hero)",
    "::view-transition-image-pair(spec-ae-hero.spec---ae-cls)",
    "::view-transition-old(spec-ae-hero)",
    "::view-transition-new(spec---ae-hero)",
    "html:active-view-transition-type(spec-ae-slide, spec---ae-slide-type)",
    // Counter Styles L3 & Counters L3
    "@counter-style spec-ae-thumbs",
    "@counter-style spec---ae-dashed-cs",
    "@counter-style spec-ae-derived",
    "system: extends spec-ae-thumbs;",
    "fallback: spec---ae-dashed-cs;",
    "speak-as: spec-ae-thumbs;",
    "speak-as: words;",
    "fallback: decimal;",
    "list-style: spec-ae-thumbs;",
    "list-style-type: spec---ae-dashed-cs;",
    "list-style: spec-ae-derived;",
    "list-style-type: disc;",
    "counter-reset: spec-ae-sec 0 reversed(spec-ae-rev) spec---ae-dashed-cnt;",
    "counter-increment: spec-ae-sec 1;",
    "counter-set: spec-ae-rev 2;",
    "counter-reset: list-item page pages none;",
    'counter(spec-ae-sec, spec-ae-thumbs) " / " counters(spec-ae-rev, ".", spec---ae-dashed-cs) " / " counter(spec---ae-dashed-cnt)',
    'target-counter(attr(href url), spec-ae-sec, spec-ae-thumbs) " - " target-counters(attr(href url), spec-ae-rev, ".", spec---ae-dashed-cs)',
    // Namespace isolation for counters vs counter-styles
    "@counter-style spec-ae-cs-only",
    "counter-reset: spec-ae-cnt-only;",
    "list-style-type: ae-cnt-only;",
    'content: counter(ae-cs-only) " " counter(ae-ext-cnt, ae-ext-cs);',
    // Non-scoped CSS features
    "@layer ae-layer.utilities",
    "will-change: transform;",
    "transition-property: opacity;",
    "font-family: AeCustomFont;",
    "color-scheme: light dark;",
    "padding-top: env(ae-safe-top);",
    "page: ae-named-page;",
    "@font-feature-values AeFont",
    "@page ae-named-page",
    ".spec-ae-stateful:state(ae-checked)::part(ae-part)::highlight(ae-hl)",
  ]) {
    expect(css).toContain(snippet);
  }
});

it("should scope all W3C dashedIdents features with namespace isolation", () => {
  expect(allEnabled).toMatchObject({
    "ae-mode": "--spec-ae-mode",
    "ae-size": "--spec-ae-size",
    "ae-accent": "--spec-ae-accent",
    "ae-profile": "--spec-ae-profile",
    "ae-warm": "--spec-ae-warm",
    "ae-cool": "--spec-ae-cool",
    "ae-flip-top": "--spec-ae-flip-top",
    "ae-btn-anchor": "--spec-ae-btn-anchor",
    "ae-sec-anchor": "--spec-ae-sec-anchor",
    "ae-sc-tl": "--spec-ae-sc-tl",
    "ae-sc-short": "--spec-ae-sc-short",
    "ae-vw-tl": "--spec-ae-vw-tl",
    "ae-vw-short": "--spec-ae-vw-short",
    "ae-pt-tl": "--spec-ae-pt-tl",
    "ae-pt-short": "--spec-ae-pt-short",
    "ae-tl-trig": "--spec-ae-tl-trig",
    "ae-tl-trig-short": "--spec-ae-tl-trig-short",
    "ae-tl-trig-two": "--spec-ae-tl-trig-two",
    "ae-ev-trig": "--spec-ae-ev-trig",
    "ae-ev-trig-short": "--spec-ae-ev-trig-short",
  });

  expect(allEnabled).not.toHaveProperty("device-cmyk");
  expect(allEnabled).not.toHaveProperty("ae-undeclared-var");

  for (const snippet of [
    "@property --spec-ae-mode",
    "@property --spec-ae-size",
    "--spec-ae-accent: teal;",
    "color: var(--spec-ae-accent);",
    "width: inherit(--spec-ae-size, var(--ae-undeclared-var));",
    "border-color: inherit(color);",
    "border-radius: if(style(--spec-ae-mode: on): 4px; else: 0px);",
    "transition-property: --spec-ae-size, opacity;",
    "transition: --spec-ae-accent 0.3s ease, transform 0.2s;",
    "@container style(--spec-ae-mode: on) and style(--spec-ae-size)",
    "@container style((--spec-ae-mode: on) and (--spec-ae-size > 5px))",
    "@color-profile --spec-ae-profile",
    "@color-profile device-cmyk",
    "@font-palette-values --spec-ae-warm",
    "@font-palette-values --spec-ae-cool",
    "font-palette: --spec-ae-warm;",
    "font-palette: palette-mix(in lch, --spec-ae-warm 30%, --spec-ae-cool 70%);",
    "font-palette: palette-mix(in --spec-ae-profile, --spec-ae-warm 40%, --spec-ae-cool 60%);",
    "color: color(--spec-ae-profile 0.1 0.2 0.3);",
    "background-color: color(from red --spec-ae-profile r g b);",
    "border-color: color(--ae-profile from global 0.1 0.2 0.3);",
    "outline-color: color-mix(in --spec-ae-profile, red 50%, blue);",
    "@position-try --spec-ae-flip-top",
    "anchor-name: --spec-ae-btn-anchor, --spec-ae-sec-anchor;",
    "position-anchor: --spec-ae-btn-anchor;",
    "anchor-scope: --spec-ae-btn-anchor;",
    "position-try-fallbacks: --spec-ae-flip-top, flip-block;",
    "position-try: most-width --spec-ae-flip-top;",
    "top: anchor(--spec-ae-btn-anchor bottom, 0px);",
    "width: anchor-size(--spec-ae-sec-anchor width);",
    "@container anchored(fallback: --spec-ae-flip-top)",
    "scroll-timeline-name: --spec-ae-sc-tl;",
    "scroll-timeline: --spec-ae-sc-short block;",
    "view-timeline-name: --spec-ae-vw-tl;",
    "view-timeline: --spec-ae-vw-short inline;",
    "pointer-timeline-name: --spec-ae-pt-tl;",
    "pointer-timeline: --spec-ae-pt-short x;",
    "timeline-scope: --spec-ae-sc-tl, --spec-ae-vw-tl;",
    "animation-timeline: --spec-ae-sc-short, --spec-ae-pt-tl;",
    "timeline-trigger-name: --spec-ae-tl-trig;",
    "timeline-trigger-source: --spec-ae-vw-tl;",
    "timeline-trigger: --spec-ae-tl-trig-short --spec-ae-sc-tl entry 0% exit 100%, --spec-ae-tl-trig-two --spec-ae-pt-short;",
    "event-trigger-name: --spec-ae-ev-trig;",
    "event-trigger: --spec-ae-ev-trig-short click;",
    "trigger-scope: --spec-ae-tl-trig, --spec-ae-ev-trig;",
    "animation-trigger: --spec-ae-tl-trig-short play, --spec-ae-ev-trig-short pause;",
    // Namespace isolation for --ae-ns-var (only custom property declared)
    "--spec-ae-ns-var: 1;",
    "font-palette: --ae-ns-var;",
    "position-anchor: --ae-ns-var;",
    "anchor-scope: --ae-ns-var;",
    "animation-timeline: --ae-ns-var;",
    "animation-trigger: --ae-ns-var;",
    "position-try-fallbacks: --ae-ns-var;",
    "color: color(--ae-ns-var 0 0 0);",
  ]) {
    expect(css).toContain(snippet);
  }
});

it("should gate customIdents and dashedIdents independently", () => {
  // customOnly: customIdents = true, dashedIdents = false
  expect(customOnly).toMatchObject({
    "co-box": "spec-co-box",
    "co-slide": "spec-co-slide",
    "--co-slide": "spec---co-slide",
    "--co-vt": "spec---co-vt",
    "co-cls": "spec-co-cls",
    "co-thumbs": "spec-co-thumbs",
    "co-sec": "spec-co-sec",
  });
  for (const excluded of [
    "co-var",
    "co-palette",
    "co-anchor",
    "co-try",
    "co-tl",
    "co-trig",
    "co-profile",
  ]) {
    expect(customOnly).not.toHaveProperty(excluded);
  }
  for (const snippet of [
    "types: spec-co-slide spec---co-slide;",
    "view-transition-name: spec---co-vt;",
    "view-transition-class: spec-co-cls;",
    "list-style: spec-co-thumbs;",
    "counter-reset: spec-co-sec;",
    "content: counter(spec-co-sec, spec-co-thumbs);",
    "::view-transition-group-children(spec---co-vt)",
    "html:active-view-transition-type(spec-co-slide, spec---co-slide)",
    "--co-var: 1px;",
    "color: var(--co-var);",
    "font-palette: --co-palette;",
    "position-anchor: --co-anchor;",
    "anchor-name: --co-anchor;",
    "position-try-fallbacks: --co-try;",
    "scroll-timeline-name: --co-tl;",
    "animation-timeline: --co-tl;",
    "timeline-trigger: --co-trig --co-tl;",
    "animation-trigger: --co-trig;",
    "background-color: color(--co-profile 0 0 0);",
    "@font-palette-values --co-palette",
    "@position-try --co-try",
    "@color-profile --co-profile",
  ]) {
    expect(css).toContain(snippet);
  }

  // dashedOnly: customIdents = false, dashedIdents = true
  expect(dashedOnly).toMatchObject({
    "do-box": "spec-do-box",
    "do-var": "--spec-do-var",
    "do-palette": "--spec-do-palette",
    "do-anchor": "--spec-do-anchor",
    "do-try": "--spec-do-try",
    "do-tl": "--spec-do-tl",
    "do-trig": "--spec-do-trig",
    "do-profile": "--spec-do-profile",
  });
  for (const excluded of [
    "do-slide",
    "--do-slide",
    "--do-vt",
    "do-cls",
    "do-thumbs",
    "do-sec",
  ]) {
    expect(dashedOnly).not.toHaveProperty(excluded);
  }
  for (const snippet of [
    "types: do-slide --do-slide;",
    "view-transition-name: --do-vt;",
    "view-transition-class: do-cls;",
    "list-style: do-thumbs;",
    "counter-reset: do-sec;",
    "content: counter(do-sec, do-thumbs);",
    "::view-transition-group-children(--do-vt)",
    "html:active-view-transition-type(do-slide, --do-slide)",
    "--spec-do-var: 1px;",
    "color: var(--spec-do-var);",
    "font-palette: --spec-do-palette;",
    "position-anchor: --spec-do-anchor;",
    "anchor-name: --spec-do-anchor;",
    "position-try-fallbacks: --spec-do-try;",
    "scroll-timeline-name: --spec-do-tl;",
    "animation-timeline: --spec-do-tl;",
    "timeline-trigger: --spec-do-trig --spec-do-tl;",
    "animation-trigger: --spec-do-trig;",
    "background-color: color(--spec-do-profile 0 0 0);",
    "@font-palette-values --spec-do-palette",
    "@position-try --spec-do-try",
    "@color-profile --spec-do-profile",
  ]) {
    expect(css).toContain(snippet);
  }

  // bothDisabled: customIdents = false, dashedIdents = false
  expect({ ...bothDisabled }).toEqual({
    "bd-box": "spec-bd-box",
  });
  for (const snippet of [
    "types: bd-slide --bd-slide;",
    "view-transition-name: --bd-vt;",
    "list-style: bd-thumbs;",
    "counter-reset: bd-sec;",
    "content: counter(bd-sec, bd-thumbs);",
    "--bd-var: 1px;",
    "font-palette: --bd-palette;",
    "position-try-fallbacks: --bd-try;",
    "timeline-trigger: --bd-trig --bd-tl;",
    "@font-palette-values --bd-palette",
    "@position-try --bd-try",
    "@color-profile --bd-profile",
  ]) {
    expect(css).toContain(snippet);
  }
});

it("should leave at-rule and property idents unscoped in css/global mode unless :local is explicit", () => {
  expect({ ...globalMode }).toEqual({
    "gm-local-box": "global-mode_css-gm-local-box",
    "gm-local-prop": "--global-mode_css-gm-local-prop",
    "gm-local-palette": "--global-mode_css-gm-local-palette",
    "--gm-local-vt": "global-mode_css---gm-local-vt",
  });
  for (const snippet of [
    "@property --gm-prop",
    "@property --global-mode_css-gm-local-prop",
    "@font-palette-values --gm-palette",
    "@font-palette-values --global-mode_css-gm-local-palette",
    "@position-try --gm-try",
    "@color-profile --gm-profile",
    "@counter-style gm-thumbs",
    "types: gm-slide --gm-slide;",
    "--gm-var: green;",
    "color: var(--gm-var);",
    "border-color: var(--gm-prop);",
    "font-palette: --gm-palette;",
    "view-transition-name: --gm-vt;",
    ".global-mode_css-gm-local-box",
    "color: var(--global-mode_css-gm-local-prop);",
    "font-palette: --global-mode_css-gm-local-palette;",
    "view-transition-name: global-mode_css---gm-local-vt;",
  ]) {
    expect(css).toContain(snippet);
  }
});

it("should not misclassify leading-underscore dashed LocalIdent under [local] template", () => {
  expect(localTemplate).toMatchObject({
    "lt-box": "lt-box",
    ltBox: "lt-box",
    "lt-dash": "--lt-dash",
    "--lt-dash": "_--lt-dash",
    ltDash: "--lt-dash",
    "lt-box-rev": "lt-box-rev",
    ltBoxRev: "lt-box-rev",
    "lt-rev": "--lt-rev",
    "--lt-rev": "_--lt-rev",
    ltRev: "_--lt-rev",
  });
  expect(css).toContain("view-transition-name: _--lt-dash;");
  expect(css).toContain("--lt-dash: red;");
  expect(css).toContain("view-transition-name: _--lt-rev;");
  expect(css).toContain("--lt-rev: blue;");
});
