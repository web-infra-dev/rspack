use std::fmt::Write as _;

use indoc::writedoc;
use rspack_core::{Module as RspackCoreModule, NormalModule, RscModuleType};
use rspack_error::Result;
use rspack_util::json_stringify_str;
use swc::atoms::Wtf8Atom;

fn render_server_entry(resource: &str, server_refs: &[Wtf8Atom], is_cjs: bool) -> String {
  let header = if is_cjs {
    "const { createServerEntry } = require(\"react-server-dom-rspack/server\");\n"
  } else {
    "import { createServerEntry } from \"react-server-dom-rspack/server\";\n"
  };

  let mut refs = server_refs
    .iter()
    .filter_map(|name| name.as_str())
    .peekable();
  if refs.peek().is_none() {
    return header.to_owned();
  }

  let request = json_stringify_str(&format!("{resource}?rsc-server-entry-proxy=true"));
  let resource = json_stringify_str(resource);
  // Each export repeats both paths. Allow space for the syntax and a typical identifier.
  let bytes_per_export = request.len() + resource.len() + if is_cjs { 64 } else { 128 };
  let mut source = String::with_capacity(header.len() + server_refs.len() * bytes_per_export);
  source.push_str(header);
  for ident in refs {
    match (is_cjs, ident) {
      (true, "default") => writedoc! {
        source,
        r#"
          module.exports = createServerEntry(
            require({request}),
            {resource}
          );
        "#,
        request = request,
        resource = resource,
      },
      (true, ident) => writedoc! {
        source,
        r#"
          exports.{ident} = createServerEntry(
            require({request}).{ident},
            {resource}
          );
        "#,
        ident = ident,
        request = request,
        resource = resource,
      },
      (false, "default") => writedoc! {
        source,
        r#"
          import _default from {request};
          export default createServerEntry(
            _default,
            {resource}
          );
        "#,
        request = request,
        resource = resource,
      },
      (false, ident) => writedoc! {
        source,
        r#"
          import {{ {ident} as _original_{ident} }} from {request};
          export const {ident} = createServerEntry(
            _original_{ident},
            {resource}
          );
        "#,
        ident = ident,
        request = request,
        resource = resource,
      },
    }
    .expect("writing to a String cannot fail");
  }
  source
}

pub fn to_server_entry(module: &NormalModule) -> Result<Option<String>> {
  if module
    .get_layer()
    .is_none_or(|layer| layer != "react-server-components")
  {
    return Ok(None);
  }

  let build_info = module.build_info();
  let Some(rsc) = build_info.rsc.as_ref() else {
    return Ok(None);
  };

  match rsc.module_type {
    RscModuleType::ServerEntry => {
      if rsc
        .server_refs
        .iter()
        .any(|server_ref| server_ref.as_str() == Some("*"))
      {
        return Err(rspack_error::error!(
          r#"It's currently unsupported to use "export *" in a server entry. Please use named exports instead."#
        ));
      }

      Ok(Some(render_server_entry(
        module.resource_resolved_data().resource(),
        &rsc.server_refs,
        rsc.is_cjs,
      )))
    }
    RscModuleType::Client => {
      if rsc
        .client_refs
        .iter()
        .any(|client_ref| client_ref.as_str() == Some("*"))
      {
        Err(rspack_error::error!(
          r#"It's currently unsupported to use "export *" in a client boundary. Please use named exports instead."#
        ))
      } else {
        Ok(None)
      }
    }
    _ => Ok(None),
  }
}
