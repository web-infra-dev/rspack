use crate::support::*;

#[test]
fn css_modules_local_var_unexpected() {
  let input = indoc! {r#"
        .vars {
            color: var(local-color);
        }
    "#};
  let (_, warnings) = collect_dependencies(input, Mode::Local);
  assert_warning(input, &warnings[0], "lo");
}

#[test]
fn css_modules_local_var_1() {
  let input = indoc! {r#"
        .vars {
            color: var(--local-color, red);
            --local-color: red;
        }
        .globalVars :global {
            color: var(--global-color);
            --global-color: red;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".vars", false);
  assert_local_var_dependency(input, &dependencies[1], "local-color", None);
  assert_local_var_decl_dependency(input, &dependencies[2], "local-color");
  assert_local_class_dependency(input, &dependencies[3], ".globalVars", false);
  assert_replace_dependency(input, &dependencies[4], "", ":global ");
}

#[test]
fn css_modules_local_var_2() {
  let input = indoc! {r#"
        .bar {
            a: var(--color1 from "./b.css", red);
            b: var(--color2 from './b.css', red);
            c: var(--color3 from global, red);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".bar", false);
  assert_local_var_dependency(input, &dependencies[1], "color1", Some("\"./b.css\""));
  assert_local_var_dependency(input, &dependencies[2], "color2", Some("'./b.css'"));
  assert_local_var_dependency(input, &dependencies[3], "color3", Some("global"));
  assert_eq!(dependencies.len(), 4);
}

#[test]
fn css_modules_local_var_minified_1() {
  let input = "body{margin:0;font-family:var(--bs-body-font-family);}";
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_var_dependency(input, &dependencies[0], "bs-body-font-family", None);
}

#[test]
fn css_modules_local_var_minified_2() {
  let input = ".table-primary{--bs-table-color:#000;--bs-table-border-color:#a6b5cc;color:var(--bs-table-color);border-color:var(--bs-table-border-color)}";
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".table-primary", false);
  assert_local_var_decl_dependency(input, &dependencies[1], "bs-table-color");
  assert_local_var_decl_dependency(input, &dependencies[2], "bs-table-border-color");
  assert_local_var_dependency(input, &dependencies[3], "bs-table-color", None);
  assert_local_var_dependency(input, &dependencies[4], "bs-table-border-color", None);
}

#[test]
fn css_modules_property() {
  let input = indoc! {r#"
        @property --my-color {
            syntax: "<color>";
            inherits: false;
            initial-value: #c0ffee;
        }
        .class {
            color: var(--my-color);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_var_decl_dependency(input, &dependencies[0], "my-color");
  assert_local_class_dependency(input, &dependencies[1], ".class", false);
  assert_local_var_dependency(input, &dependencies[2], "my-color", None);
}

#[test]
fn css_modules_counter_style() {
  let input = indoc! {r#"
        @counter-style circles {
            symbols: Ⓐ Ⓑ Ⓒ;
        }
        ul {
            list-style: circles;
        }
        ol {
            list-style-type: none;
        }
        li {
            list-style-type: disc;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_counter_style_decl_dependency(input, &dependencies[0], "circles");
  assert_local_counter_style_dependency(input, &dependencies[1], "circles");
}

#[test]
fn css_modules_reserved_values_are_ascii_case_insensitive() {
  let input = indoc! {r#"
        .case-insensitive {
            animation: LiNeAr 1s;
            list-style: NoNe;
            container: NoRmAl;
            GrId-CoLuMn: SpAn 1;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".case-insensitive", false);
  assert_eq!(dependencies.len(), 1);
}

#[test]
fn css_modules_semantic_keywords_decode_css_escapes() {
  let input = indoc! {r#"
        .escaped {
            animation: l\69 near 1s;
            list-style: n\6f ne;
            grid-column: s\70 an 1;
            container: n\6f rmal;
            an\69 mation: fade 1s;
            color: v\61 r(--theme);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".escaped", false);
  assert_local_keyframes_dependency(input, &dependencies[1], "fade");
  assert_local_var_dependency(input, &dependencies[2], "theme", None);
  assert_eq!(dependencies.len(), 3);
}

#[test]
fn css_modules_dependency_functions_are_ascii_case_insensitive() {
  let input = indoc! {r#"
        .images {
            a: URL("a.png");
            b: IMAGE-SET("b.png" 1x);
            c: -WEBKIT-IMAGE-SET("c.png" 1x);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".images", false);
  assert_url_dependency(
    input,
    &dependencies[1],
    "a.png",
    UrlRangeKind::String,
    "\"a.png\"",
  );
  assert_url_dependency(
    input,
    &dependencies[2],
    "b.png",
    UrlRangeKind::Function,
    "\"b.png\"",
  );
  assert_url_dependency(
    input,
    &dependencies[3],
    "c.png",
    UrlRangeKind::Function,
    "\"c.png\"",
  );
  assert_eq!(dependencies.len(), 4);
}

#[test]
fn css_modules_vendor_prefixed_keywords_are_ascii_case_insensitive() {
  let input = indoc! {r#"
        @-WEBKIT-KEYFRAMES fade {}
        .animated {
            -WEBKIT-ANIMATION: fade 1s;
            -WEBKIT-ANIMATION-NAME: other;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_keyframes_decl_dependency(input, &dependencies[0], "fade");
  assert_local_class_dependency(input, &dependencies[1], ".animated", false);
  assert_local_keyframes_dependency(input, &dependencies[2], "fade");
  assert_local_keyframes_dependency(input, &dependencies[3], "other");
  assert_eq!(dependencies.len(), 4);
}

#[test]
fn css_modules_font_palette() {
  let input = indoc! {r#"
        @font-palette-values --Cooler {
            font-family: Bixa;
            base-palette: 1;
            override-colors: 1 #7EB7E4;
        }
        .foo {
            font-palette: --Cooler;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_font_palette_decl_dependency(input, &dependencies[0], "Cooler");
  assert_local_class_dependency(input, &dependencies[1], ".foo", false);
  assert_local_font_palette_dependency(input, &dependencies[2], "Cooler");
  assert_eq!(dependencies.len(), 3);
}

#[test]
fn css_modules_keyframes_unexpected() {
  let input = indoc! {r#"
        @keyframes $aaa {
            0% { color: var(--theme-color1); }
            100% { color: var(--theme-color2); }
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert_warning(input, &warnings[0], "$a");
  assert_eq!(warnings.len(), 1);
  assert_local_var_dependency(input, &dependencies[0], "theme-color1", None);
  assert_local_var_dependency(input, &dependencies[1], "theme-color2", None);
  assert_eq!(dependencies.len(), 2);
}

#[test]
fn css_modules_keyframes_1() {
  let input = indoc! {r#"
        @keyframes localkeyframes {
            0% { color: var(--theme-color1); }
            100% { color: var(--theme-color2); }
        }
        @keyframes localkeyframes2 {
            0% { left: 0; }
            100% { left: 100px; }
        }
        .animation {
            animation-name: localkeyframes;
            animation: 3s ease-in 1s 2 reverse both paused localkeyframes, localkeyframes2;
            --theme-color1: red;
            --theme-color2: blue;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_keyframes_decl_dependency(input, &dependencies[0], "localkeyframes");
  assert_local_var_dependency(input, &dependencies[1], "theme-color1", None);
  assert_local_var_dependency(input, &dependencies[2], "theme-color2", None);
  assert_local_keyframes_decl_dependency(input, &dependencies[3], "localkeyframes2");
  assert_local_class_dependency(input, &dependencies[4], ".animation", false);
  assert_local_keyframes_dependency(input, &dependencies[5], "localkeyframes");
  assert_local_keyframes_dependency(input, &dependencies[6], "localkeyframes");
  assert_local_keyframes_dependency(input, &dependencies[7], "localkeyframes2");
  assert_local_var_decl_dependency(input, &dependencies[8], "theme-color1");
  assert_local_var_decl_dependency(input, &dependencies[9], "theme-color2");
  assert_eq!(dependencies.len(), 10);
}

#[test]
fn css_modules_keyframes_2() {
  let input = indoc! {r#"
        @keyframes slidein {
            from { width: 300%; }
            to { width: 100%; }
        }
        .class {
            --animation-name: slidein;
            animation:
                var(--animation-name) 3s,
                3s linear 1s infinite running env(slidein),
                3s linear env(slidein, var(--baz)) infinite running slidein;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_keyframes_decl_dependency(input, &dependencies[0], "slidein");
  assert_local_class_dependency(input, &dependencies[1], ".class", false);
  assert_local_var_decl_dependency(input, &dependencies[2], "animation-name");
  assert_local_var_dependency(input, &dependencies[3], "animation-name", None);
  assert_local_var_dependency(input, &dependencies[4], "baz", None);
  assert_local_keyframes_dependency(input, &dependencies[5], "slidein");
  assert_eq!(dependencies.len(), 6);
}

#[test]
fn css_modules_keyframes_3() {
  let input = "@keyframes :local(foo) {}";
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_replace_dependency(input, &dependencies[0], "", ":local(");
  assert_local_keyframes_decl_dependency(input, &dependencies[1], "foo");
  assert_replace_dependency(input, &dependencies[2], "", ")");
  assert_eq!(dependencies.len(), 3);
}

#[test]
fn css_modules_keyframes_4() {
  let input = indoc! {r#"
        @keyframes foo {}
        :local(.class) {
            animation-name: foo;
        }
        @keyframes :local(bar) {}
        :local .class2 {
            animation-name: bar;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Global);
  assert!(warnings.is_empty());
  // @keyframes foo
  assert_replace_dependency(input, &dependencies[0], "", ":local(");
  assert_local_class_dependency(input, &dependencies[1], ".class", true);
  assert_replace_dependency(input, &dependencies[2], "", ")");
  // @keyframes :local(bar)
  assert_replace_dependency(input, &dependencies[3], "", ":local(");
  assert_local_keyframes_decl_dependency(input, &dependencies[4], "bar");
  assert_replace_dependency(input, &dependencies[5], "", ")");
  assert_replace_dependency(input, &dependencies[6], "", ":local ");
  assert_local_class_dependency(input, &dependencies[7], ".class2", true);
  assert_local_keyframes_dependency(input, &dependencies[8], "bar");
  assert_eq!(dependencies.len(), 9);
}

#[test]
fn css_modules_container() {
  let input = indoc! {r#"
        .card {
            container-name: summary;
            container: card / inline-size;
        }
        @container summary (min-width: 400px) {
            .title {
                color: red;
            }
        }
        @container (width > 400px) {
            .content {
                color: blue;
            }
        }
        @container card style(--responsive: true) {
            .box {
                color: green;
            }
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".card", false);
  assert_local_container_decl_dependency(input, &dependencies[1], "summary");
  assert_local_container_decl_dependency(input, &dependencies[2], "card");
  assert_local_container_dependency(input, &dependencies[3], "summary");
  assert_local_class_dependency(input, &dependencies[4], ".title", false);
  assert_local_class_dependency(input, &dependencies[5], ".content", false);
  assert_local_container_dependency(input, &dependencies[6], "card");
  assert_local_class_dependency(input, &dependencies[7], ".box", false);
  assert_eq!(dependencies.len(), 8);
}

#[test]
fn css_modules_function() {
  let input = indoc! {r#"
        @function --transparent(--color, --alpha) {
            result: var(--color);
        }
        .box {
            --base-color: #faa6ff;
            background-color: --transparent(var(--base-color), 0.8);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_function_decl_dependency(input, &dependencies[0], "transparent");
  assert_local_var_dependency(input, &dependencies[1], "color", None);
  assert_local_class_dependency(input, &dependencies[2], ".box", false);
  assert_local_var_decl_dependency(input, &dependencies[3], "base-color");
  assert_local_function_dependency(input, &dependencies[4], "transparent");
  assert_local_var_dependency(input, &dependencies[5], "base-color", None);
  assert_eq!(dependencies.len(), 6);
}

#[test]
fn css_modules_function_with_braced_argument() {
  let input = indoc! {r#"
        @function --max-plus-x(--list, --x) {
            result: calc(max(var(--list)) + var(--x));
        }
        .box {
            width: --max-plus-x({1px, 7px, 2px}, 3px);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_function_decl_dependency(input, &dependencies[0], "max-plus-x");
  assert_local_var_dependency(input, &dependencies[1], "list", None);
  assert_local_var_dependency(input, &dependencies[2], "x", None);
  assert_local_class_dependency(input, &dependencies[3], ".box", false);
  assert_local_function_dependency(input, &dependencies[4], "max-plus-x");
  assert_eq!(dependencies.len(), 5);
}

#[test]
fn css_modules_function_explicit_local() {
  let input = indoc! {r#"
        @function :local(--transparent-local)(--color, --alpha) {
            result: var(--color);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_replace_dependency(input, &dependencies[0], "", ":local(");
  assert_local_function_decl_dependency(input, &dependencies[1], "transparent-local");
  assert_replace_dependency(input, &dependencies[2], "", ")");
  assert_local_var_dependency(input, &dependencies[3], "color", None);
  assert_eq!(dependencies.len(), 4);
}

#[test]
fn css_modules_grid() {
  let input = indoc! {r#"
        .layout {
            grid-template-areas:
                "header header"
                "sidebar main";
            grid-area: header;
            grid-row: sidebar;
            grid-template: "hero hero" auto / 1fr 1fr;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".layout", false);
  assert_local_grid_decl_dependency(input, &dependencies[1], "header");
  assert_local_grid_decl_dependency(input, &dependencies[2], "header");
  assert_local_grid_decl_dependency(input, &dependencies[3], "sidebar");
  assert_local_grid_decl_dependency(input, &dependencies[4], "main");
  assert_local_grid_dependency(input, &dependencies[5], "header");
  assert_local_grid_dependency(input, &dependencies[6], "sidebar");
  assert_local_grid_decl_dependency(input, &dependencies[7], "hero");
  assert_local_grid_decl_dependency(input, &dependencies[8], "hero");
  assert_eq!(dependencies.len(), 9);
}

#[test]
fn css_modules_ident_start_includes_u0080() {
  let input = ".\u{80} {}";
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".\u{80}", false);
  assert_eq!(dependencies.len(), 1);
}

#[test]
fn css_modules_at_rule_1() {
  let input = indoc! {r#"
        @layer framework.container {
            .class {
                color: red;
            }
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".class", false);
  assert_eq!(dependencies.len(), 1);
}

#[test]
fn css_modules_at_rule_2() {
  let input = indoc! {r#"
        @page {
            .class {
                color: red;
            }
        }
        @page :left, :top {
            .class2 {
                color: red;
            }
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".class", false);
  assert_local_class_dependency(input, &dependencies[1], ".class2", false);
  assert_eq!(dependencies.len(), 2);
}

#[test]
fn css_modules_at_rule_3() {
  let input = indoc! {r#"
        .article-body {
            color: red;
        }
        @scope (.article-body) to (figure) {
            .img {
                background-color: goldenrod;
            }
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".article-body", false);
  assert_local_class_dependency(input, &dependencies[1], ".article-body", false);
  assert_local_class_dependency(input, &dependencies[2], ".img", false);
  assert_eq!(dependencies.len(), 3);
}

#[test]
fn css_modules_local_var_global_mode() {
  let input = indoc! {r#"
        :local .box {
            color: var(--local-prop);
            --local-prop: red;
        }
        .global {
            color: var(--global-prop);
            --global-prop: red;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Global);
  assert!(warnings.is_empty());
  assert_replace_dependency(input, &dependencies[0], "", ":local ");
  assert_local_class_dependency(input, &dependencies[1], ".box", true);
  assert_local_var_dependency(input, &dependencies[2], "local-prop", None);
  assert_local_var_decl_dependency(input, &dependencies[3], "local-prop");
  assert_eq!(dependencies.len(), 4);
}

#[test]
fn css_modules_font_palette_mix() {
  let input = indoc! {r#"
        @font-palette-values --warm {
            font-family: Bixa;
        }
        @font-palette-values --cool {
            font-family: Bixa;
        }
        .foo {
            font-palette: palette-mix(in lch, --warm 30%, --cool 70%);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_font_palette_decl_dependency(input, &dependencies[0], "warm");
  assert_local_font_palette_decl_dependency(input, &dependencies[1], "cool");
  assert_local_class_dependency(input, &dependencies[2], ".foo", false);
  assert_local_font_palette_dependency(input, &dependencies[3], "warm");
  assert_local_font_palette_dependency(input, &dependencies[4], "cool");
  assert_eq!(dependencies.len(), 5);
}

#[test]
fn css_modules_global_mode_at_rule_decls() {
  let input = indoc! {r#"
        @property --global-prop { syntax: "*"; }
        @property :local(--local-prop) { syntax: "*"; }
        @font-palette-values --global-pal { font-family: Bixa; }
        @font-palette-values :local(--local-pal) { font-family: Bixa; }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Global);
  assert!(warnings.is_empty());
  assert_replace_dependency(input, &dependencies[0], "", ":local(");
  assert_local_var_decl_dependency(input, &dependencies[1], "local-prop");
  assert_replace_dependency(input, &dependencies[2], "", ")");
  assert_replace_dependency(input, &dependencies[3], "", ":local(");
  assert_local_font_palette_decl_dependency(input, &dependencies[4], "local-pal");
  assert_replace_dependency(input, &dependencies[5], "", ")");
  assert_eq!(dependencies.len(), 6);
}

#[test]
fn css_modules_important_in_special_values() {
  let input = indoc! {r#"
        .box {
            container: card / inline-size !important;
            container-name: tall ! important;
            list-style-type: extend-thumbs !important;
            list-style: extend-thumbs ! /* comment */ important;
            list-style: square !important;
            grid-column: col-start / col-start 5 !important;
            grid-area: some-area !\69mportant;
            grid-template-areas: "important";
            grid-area: important;
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".box", false);
  assert_local_container_decl_dependency(input, &dependencies[1], "card");
  assert_local_container_decl_dependency(input, &dependencies[2], "tall");
  assert_local_counter_style_dependency(input, &dependencies[3], "extend-thumbs");
  assert_local_counter_style_dependency(input, &dependencies[4], "extend-thumbs");
  assert_local_grid_dependency(input, &dependencies[5], "col-start");
  assert_local_grid_dependency(input, &dependencies[6], "col-start");
  assert_local_grid_dependency(input, &dependencies[7], "some-area");
  assert_local_grid_decl_dependency(input, &dependencies[8], "important");
  assert_local_grid_dependency(input, &dependencies[9], "important");
  assert_eq!(dependencies.len(), 10);
}

#[test]
fn css_modules_reserved_double_hyphen_not_renamed() {
  let input = indoc! {r#"
        :root {
            --: "reserved";
            -\-: "escaped-1";
            \2d -: "escaped-2";
            \2d\2d: "escaped-3";
        }
        @property -- {
            syntax: "<color>";
            inherits: false;
            initial-value: #c0ffee;
        }
        @function --() {}
        @container style(--: 1) {
            .in-container { color: red; }
        }
        .reserved {
            a: var(--);
            b: var(--, var(--fallback));
            c: var(-\-);
            d: var(\2d -);
            e: inherit(--);
            f: --();
            transition-property: --;
        }
        .after {
            --ok: 1;
            --fallback: red;
            ---: 2;
            ----a: 3;
            color: var(--ok);
            background: var(---);
            border-color: var(----a);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
  assert_local_class_dependency(input, &dependencies[0], ".in-container", false);
  assert_local_class_dependency(input, &dependencies[1], ".reserved", false);
  assert_local_var_dependency(input, &dependencies[2], "fallback", None);
  assert_local_class_dependency(input, &dependencies[3], ".after", false);
  assert_local_var_decl_dependency(input, &dependencies[4], "ok");
  assert_local_var_decl_dependency(input, &dependencies[5], "fallback");
  assert_local_var_decl_dependency(input, &dependencies[6], "-");
  assert_local_var_decl_dependency(input, &dependencies[7], "--a");
  assert_local_var_dependency(input, &dependencies[8], "ok", None);
  assert_local_var_dependency(input, &dependencies[9], "-", None);
  assert_local_var_dependency(input, &dependencies[10], "--a", None);
  assert_eq!(dependencies.len(), 11);
}

#[test]
fn css_modules_local_var_from_clause_ranges() {
  let input = indoc! {r#"
        .box {
            a: var(--a from global);
            b: var(   --a   from   global, var(--b, red));
            c: var(--a from "./b.css");
            d: var(--a /* c */ from /* c */ "./b.css", red);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".box", false);
  assert_local_var_dependency(input, &dependencies[1], "a", Some("global"));
  assert_local_var_dependency(input, &dependencies[2], "a", Some("global"));
  assert_local_var_dependency(input, &dependencies[3], "b", None);
  assert_local_var_dependency(input, &dependencies[4], "a", Some("\"./b.css\""));
  assert_local_var_dependency(input, &dependencies[5], "a", Some("\"./b.css\""));
  assert_eq!(dependencies.len(), 6);
}

#[test]
fn css_modules_grid_shorthand_string_areas() {
  let input = indoc! {r#"
        .layout {
            grid: "a" 100px "b" 1fr;
            grid: [line-name1] "c" 100px [line-name2];
            grid: var(--x, "not-an-area");
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(input, &dependencies[0], ".layout", false);
  assert_local_grid_decl_dependency(input, &dependencies[1], "a");
  assert_local_grid_decl_dependency(input, &dependencies[2], "b");
  assert_local_grid_dependency(input, &dependencies[3], "line-name1");
  assert_local_grid_decl_dependency(input, &dependencies[4], "c");
  assert_local_grid_dependency(input, &dependencies[5], "line-name2");
  assert_local_var_dependency(input, &dependencies[6], "x", None);
  assert_eq!(dependencies.len(), 7);
}

#[test]
fn flat_value_fast_path_preserves_urls_and_nested_rules() {
  let input = indoc! {r#"
        .a {
            --bg: var(--primary);
            --img: url(./a.png);
            color: rgb(255 0 0 / 0.5);
            background: calc(10px / 2) image-set("./b.png" 1x), -webkit-image-set("./c.png" 2x);
            a:is(.nested) {
                background: URL(./d.png);
            }
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Css);
  assert!(warnings.is_empty());
  assert_url_dependency(
    input,
    &dependencies[0],
    "./a.png",
    UrlRangeKind::Function,
    "url(./a.png)",
  );
  assert_url_dependency(
    input,
    &dependencies[1],
    "./b.png",
    UrlRangeKind::Function,
    "\"./b.png\"",
  );
  assert_url_dependency(
    input,
    &dependencies[2],
    "./c.png",
    UrlRangeKind::Function,
    "\"./c.png\"",
  );
  assert_url_dependency(
    input,
    &dependencies[3],
    "./d.png",
    UrlRangeKind::Function,
    "URL(./d.png)",
  );
  assert_eq!(dependencies.len(), 4);
}

#[test]
fn flat_value_fast_path_preserves_local_vars_and_functions() {
  let local_input = indoc! {r#"
        .a {
            color: rgb(255 0 0 / var(--accent));
            --fn: --my-fn(1);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(local_input, Mode::Local);
  assert!(warnings.is_empty());
  assert_local_class_dependency(local_input, &dependencies[0], ".a", false);
  assert_local_var_dependency(local_input, &dependencies[1], "accent", None);
  assert_local_var_decl_dependency(local_input, &dependencies[2], "fn");
  assert_local_function_dependency(local_input, &dependencies[3], "my-fn");
  assert_eq!(dependencies.len(), 4);

  let global_input = indoc! {r#"
        :local .x {
            color: var(--scoped);
        }
        .y {
            color: var(--global);
        }
    "#};
  let (dependencies, warnings) = collect_dependencies(global_input, Mode::Global);
  assert!(warnings.is_empty());
  assert_replace_dependency(global_input, &dependencies[0], "", ":local ");
  assert_local_class_dependency(global_input, &dependencies[1], ".x", true);
  assert_local_var_dependency(global_input, &dependencies[2], "scoped", None);
  assert_eq!(dependencies.len(), 3);
}

#[test]
fn flat_declarations_leave_boundaries_for_local_properties_and_following_rules() {
  for ending in [";", "}", ""] {
    let input = format!(
      ".a{{margin:0;opacity:;--tone:red;color:var(--tone);top:1px}}.b{{inset:0;background:url(x.svg);left:2px{ending}"
    );
    let (dependencies, warnings) = collect_dependencies(&input, Mode::Local);
    assert!(warnings.is_empty(), "{input}");
    assert_eq!(dependencies.len(), 5);
    assert_local_class_dependency(&input, &dependencies[0], ".a", false);
    assert_local_var_decl_dependency(&input, &dependencies[1], "tone");
    assert_local_var_dependency(&input, &dependencies[2], "tone", None);
    assert_local_class_dependency(&input, &dependencies[3], ".b", false);
    assert_url_dependency(
      &input,
      &dependencies[4],
      "x.svg",
      UrlRangeKind::Function,
      "url(x.svg)",
    );
  }
}

#[test]
fn nested_rule_replays_its_leading_icss_identifier() {
  let input = indoc! {r#"
    @value tag: button;
    .a {
      margin: 0;
      /* before the type selector */ tag:hover .child { color: tag }
      --tone /**/ : tag !important;
      color: var(--tone);
    }
  "#};
  let (dependencies, warnings) = collect_dependencies(input, Mode::Local);
  assert!(warnings.is_empty());
  assert_eq!(dependencies.len(), 9);
  assert_local_class_dependency(input, &dependencies[2], ".a", false);
  assert_icss_symbol_dependency(input, &dependencies[3], "tag", "tag");
  assert_local_class_dependency(input, &dependencies[4], ".child", false);
  assert_icss_symbol_dependency(input, &dependencies[5], "tag", "tag");
  assert_local_var_decl_dependency(input, &dependencies[6], "tone");
  assert_icss_symbol_dependency(input, &dependencies[7], "tag", "tag");
  assert_local_var_dependency(input, &dependencies[8], "tone", None);
}

#[test]
fn whitespace_before_colon_preserves_value_and_selector_dependencies() {
  let input = indoc! {r#"
    .outer {
      padding : 0;
      color /* gap */ : var(--accent);
      a :hover .leaf { margin : 1px; background : url(icon.svg) }
      span .other { width: 2px }
    }
  "#};
  for mode in [Mode::Local, Mode::Pure] {
    let (dependencies, warnings) = collect_dependencies(input, mode);
    assert!(warnings.is_empty());
    assert_eq!(dependencies.len(), 5);
    assert_local_class_dependency(input, &dependencies[0], ".outer", false);
    assert_local_var_dependency(input, &dependencies[1], "accent", None);
    assert_local_class_dependency(input, &dependencies[2], ".leaf", false);
    assert_url_dependency(
      input,
      &dependencies[3],
      "icon.svg",
      UrlRangeKind::Function,
      "url(icon.svg)",
    );
    assert_local_class_dependency(input, &dependencies[4], ".other", false);
  }
}

#[test]
fn comma_lists_preserve_value_dependencies_and_nested_selector_arms() {
  let input = indoc! {r#"
    .a {
      font-family: Arial, 宋体, \46 oo, var(--fallback);
      background: none, none, url(icon.svg);
      a:hover, b:focus .child { color: var(--text) }
    }
  "#};
  for mode in [Mode::Local, Mode::Pure] {
    let (dependencies, warnings) = collect_dependencies(input, mode);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(dependencies.len(), 5);
    assert_local_class_dependency(input, &dependencies[0], ".a", false);
    assert_local_var_dependency(input, &dependencies[1], "fallback", None);
    assert_url_dependency(
      input,
      &dependencies[2],
      "icon.svg",
      UrlRangeKind::Function,
      "url(icon.svg)",
    );
    assert_local_class_dependency(input, &dependencies[3], ".child", false);
    assert_local_var_dependency(input, &dependencies[4], "text", None);
  }
}

#[test]
fn semicolon_after_nested_url_does_not_start_a_declaration() {
  let input = ".a{--items:[url(a.svg);--inner:url(b.svg)];--next:url(c.svg)}";
  for mode in [Mode::Css, Mode::Local, Mode::Pure] {
    let (dependencies, warnings) = collect_dependencies(input, mode);
    assert!(warnings.is_empty());
    let mut deps = dependencies.iter();
    if mode != Mode::Css {
      assert_local_class_dependency(input, deps.next().expect("class"), ".a", false);
      assert_local_var_decl_dependency(input, deps.next().expect("first property"), "items");
    }
    for (request, text) in [("a.svg", "url(a.svg)"), ("b.svg", "url(b.svg)")] {
      assert_url_dependency(
        input,
        deps.next().expect("nested URL"),
        request,
        UrlRangeKind::Function,
        text,
      );
    }
    if mode != Mode::Css {
      assert_local_var_decl_dependency(input, deps.next().expect("next property"), "next");
    }
    assert_url_dependency(
      input,
      deps.next().expect("final URL"),
      "c.svg",
      UrlRangeKind::Function,
      "url(c.svg)",
    );
    assert!(deps.next().is_none());
  }
}

#[test]
fn pure_declarations_preserve_magic_comments_and_selector_warnings() {
  let input = indoc! {r#"
    :global(.host) {
      box-shadow: 0 1px 2px #444, 0 2px 4px #222;
      color: red /* cssmodules-pure-ignore */;
      :global(.ignored) { margin: 0 }
      :global(.checked) { padding: 0 }
    }
  "#};
  let (_, warnings) = collect_dependencies(input, Mode::Pure);
  assert_eq!(warnings.len(), 2, "{warnings:?}");
  for (warning, selector) in warnings.iter().zip([":global(.host)", ":global(.checked)"]) {
    assert!(
      Lexer::slice_range(input, warning.range())
        .expect("selector warning")
        .contains(selector)
    );
  }
}
