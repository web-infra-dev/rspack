#[test]
fn ui() {
  dylint_testing::ui::Test::example(env!("CARGO_PKG_NAME"), "ui").run();
}
