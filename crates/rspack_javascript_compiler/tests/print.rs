use rspack_javascript_compiler::{
  JavaScriptCompiler,
  minify::{BoolOrDataConfig, JsMinifyOptions},
};
use swc_core::common::{FileName, comments::SingleThreadedComments};

#[test]
fn source_maps_do_not_change_printed_javascript() {
  // Keep both the required semicolon before '(' and the elidable one before '}'.
  let source = r#"/*! keep */
function render(value) {
  if (value) {
    log(value);
    (value || fallback)();
  }
  return `line
${value} 😀`;
}
render("\ud800");"#;

  for minify in [false, true] {
    let print = |source_map| {
      let mut options = JsMinifyOptions {
        minify,
        compress: BoolOrDataConfig::from_bool(false),
        mangle: BoolOrDataConfig::from_bool(false),
        source_map: BoolOrDataConfig::from_bool(source_map),
        ..Default::default()
      };
      options.format.preamble = "/* preamble */\n".into();
      JavaScriptCompiler::new()
        .minify(
          FileName::Custom("input.js".into()),
          source,
          options,
          None,
          None::<fn(&SingleThreadedComments)>,
        )
        .expect("input should compile")
    };

    let mapped = print(true);
    let plain = print(false);
    assert!(mapped.map.is_some());
    assert!(plain.map.is_none());
    assert_eq!(plain.code, mapped.code, "minify = {minify}");
  }
}
