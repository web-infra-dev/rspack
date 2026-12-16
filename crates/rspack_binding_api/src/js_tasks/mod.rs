mod dispatcher;
mod task;

pub(crate) use dispatcher::{
  close_owner_dispatcher, dispatcher_for_owner, ensure_owner_dispatcher,
};
use napi::bindgen_prelude::*;
pub(crate) use task::{JsTask, LoaderTask};

#[napi]
pub fn ensure_js_task_pool(env: Env, owner_thread_id: u32) -> napi::Result<()> {
  ensure_owner_dispatcher(&env, owner_thread_id)
}

#[napi]
pub fn close_js_task_pool(owner_thread_id: u32) {
  if !cfg!(target_family = "wasm") {
    close_owner_dispatcher(owner_thread_id);
  }
}
