(module
  (import "env" "__set_transform_plugin_core_pkg_diagnostics" (func $set_diagnostics (param i32 i32)))
  (import "env" "__set_transform_result" (func $set_result (param i32 i32)))
  (import "wasi_snapshot_preview1" "fd_write" (func $fd_write (param i32 i32 i32 i32) (result i32)))

  (memory (export "memory") 1)
  ;; CBOR diagnostics for SWC 88, schema 1.
  (data (i32.const 0) "\84\66" "88.0.0" "\60\60\01")
  ;; An iovec for one byte at offset 32.
  (data (i32.const 16) "\20\00\00\00\01\00\00\00")
  (data (i32.const 32) ".")

  (func (export "__get_transform_plugin_core_pkg_diag") (result i32)
    (call $set_diagnostics (i32.const 0) (i32.const 11))
    (i32.const 0))

  (func (export "__alloc") (param i32) (result i32)
    (i32.const 64))

  (func (export "__free") (param i32 i32) (result i32)
    (i32.const 0))

  (func (export "__transform_plugin_process_impl")
    (param $program i32) (param $len i32) (param i32 i32) (result i32)
    (if (call $fd_write (i32.const 1) (i32.const 16) (i32.const 1) (i32.const 24))
      (then unreachable))
    (if (i32.ne (i32.load (i32.const 24)) (i32.const 1))
      (then unreachable))
    (call $set_result (local.get $program) (local.get $len))
    (i32.const 0)))
