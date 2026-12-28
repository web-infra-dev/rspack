;; Build with wasm-tools parse plugin.wat -o plugin.wasm.
;; Emit the diagnostic supplied in this plugin's configuration.
(module
  (@custom "dylink.0" (before first) "\01\04\00\00\00\00")
  (import "env" "memory" (memory 1))
  (import "env" "swc_plugin_get_options" (func $options (param i32) (result i64)))
  (import "swc_ast" "swc_provider_diagnostic_push" (func $push (param i32 i64)))
  (func (export "swc_guest_transform") (param $input i32)
    local.get $input
    i32.const 0
    call $options
    call $push))
