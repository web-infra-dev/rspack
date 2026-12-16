use proc_macro2::{Span, TokenStream, TokenTree};
use quote::{quote, quote_spanned};
use syn::{
  Expr, ExprLit, FnArg, Ident, ItemFn, Lit, LitStr, Pat, Token,
  parse::{Parse, ParseStream},
  parse_quote,
  punctuated::Punctuated,
};

/// Expands `#[instrument(...)]` into a lightweight `rspack_tracing` span.
pub fn expand(args: TokenStream, item: TokenStream) -> TokenStream {
  let input = match syn::parse2::<ItemFn>(item) {
    Ok(input) => input,
    Err(err) => return err.to_compile_error(),
  };
  let args = match syn::parse2::<Args>(args) {
    Ok(args) => args,
    Err(err) => return err.to_compile_error(),
  };
  match expand_inner(args, input) {
    Ok(tokens) => tokens,
    Err(err) => err.to_compile_error(),
  }
}

#[derive(Default)]
struct Args {
  name: Option<Expr>,
  target: Option<Expr>,
  level: Option<Expr>,
  skip_all: bool,
  skips: Vec<String>,
  fields: Vec<FieldArg>,
}

enum SkipArg {
  Ident(Ident),
  SelfValue,
}

impl Parse for SkipArg {
  fn parse(input: ParseStream) -> syn::Result<Self> {
    if input.peek(Token![self]) {
      input.parse::<Token![self]>()?;
      Ok(Self::SelfValue)
    } else {
      Ok(Self::Ident(input.parse()?))
    }
  }
}

struct FieldArg {
  name: String,
  span: Span,
  kind: FieldKind,
  value: Expr,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum FieldKind {
  #[default]
  Plain,
  Debug,
  Display,
}

impl Parse for Args {
  fn parse(input: ParseStream) -> syn::Result<Self> {
    let mut args = Self::default();
    while !input.is_empty() {
      if input.peek(LitStr) {
        let lit: LitStr = input.parse()?;
        args.name = Some(Expr::Lit(ExprLit {
          attrs: Vec::new(),
          lit: Lit::Str(lit),
        }));
      } else {
        let ident: Ident = input.parse()?;
        match ident.to_string().as_str() {
          "name" => {
            input.parse::<Token![=]>()?;
            args.name = Some(input.parse()?);
          }
          "target" => {
            input.parse::<Token![=]>()?;
            args.target = Some(input.parse()?);
          }
          "level" => {
            input.parse::<Token![=]>()?;
            args.level = Some(input.parse()?);
          }
          "skip_all" => args.skip_all = true,
          "skip" => {
            let content;
            syn::parenthesized!(content in input);
            let skips = Punctuated::<SkipArg, Token![,]>::parse_terminated(&content)?;
            args.skips.extend(skips.into_iter().map(|skip| match skip {
              SkipArg::Ident(ident) => ident.to_string(),
              SkipArg::SelfValue => "self".to_owned(),
            }));
          }
          "fields" => {
            let content;
            syn::parenthesized!(content in input);
            args.fields = parse_fields(&content)?;
          }
          other => {
            return Err(syn::Error::new(
              ident.span(),
              format!("unsupported `instrument` argument `{other}`"),
            ));
          }
        }
      }

      if input.peek(Token![,]) {
        input.parse::<Token![,]>()?;
      }
    }
    Ok(args)
  }
}

fn parse_fields(input: ParseStream) -> syn::Result<Vec<FieldArg>> {
  let mut fields = Vec::new();
  while !input.is_empty() {
    let leading_kind = if input.peek(Token![?]) {
      input.parse::<Token![?]>()?;
      FieldKind::Debug
    } else if input.peek(Token![%]) {
      input.parse::<Token![%]>()?;
      FieldKind::Display
    } else {
      FieldKind::Plain
    };

    let (name, span, shorthand_value) = if input.peek(LitStr) {
      let lit: LitStr = input.parse()?;
      (lit.value(), lit.span(), None)
    } else {
      let first: Ident = input.parse()?;
      let span = first.span();
      let mut idents = vec![first];
      while input.peek(Token![.]) {
        input.parse::<Token![.]>()?;
        idents.push(input.parse()?);
      }
      let name = idents
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(".");
      let value: Expr = parse_quote!(#(#idents).*);
      (name, span, Some(value))
    };

    let (kind, value) = if input.peek(Token![=]) {
      input.parse::<Token![=]>()?;
      let kind = if input.peek(Token![?]) {
        input.parse::<Token![?]>()?;
        FieldKind::Debug
      } else if input.peek(Token![%]) {
        input.parse::<Token![%]>()?;
        FieldKind::Display
      } else {
        FieldKind::Plain
      };
      (kind, input.parse()?)
    } else {
      let Some(value) = shorthand_value else {
        return Err(input.error("expected `=` or a shorthand field name"));
      };
      (leading_kind, value)
    };

    fields.push(FieldArg {
      name,
      span,
      kind,
      value,
    });

    if input.peek(Token![,]) {
      input.parse::<Token![,]>()?;
    } else if !input.is_empty() {
      return Err(input.error("expected `,`"));
    }
  }
  Ok(fields)
}

fn tokens_reference(tokens: &TokenStream, idents: &[Ident]) -> bool {
  tokens.clone().into_iter().any(|token| match token {
    TokenTree::Ident(ident) => ident == "self" || idents.iter().any(|item| item == &ident),
    TokenTree::Group(group) => tokens_reference(&group.stream(), idents),
    _ => false,
  })
}

fn expand_inner(args: Args, mut input: ItemFn) -> syn::Result<TokenStream> {
  let fn_ident = input.sig.ident.clone();
  let name = args.name.unwrap_or_else(|| {
    Expr::Lit(ExprLit {
      attrs: Vec::new(),
      lit: Lit::Str(LitStr::new(&fn_ident.to_string(), fn_ident.span())),
    })
  });
  let target: Expr = args.target.unwrap_or_else(|| parse_quote!(module_path!()));
  let level = match args.level {
    Some(expr) => level_expr(expr)?,
    None => parse_quote!(::tracing::Level::INFO),
  };

  let custom_names: Vec<&str> = args
    .fields
    .iter()
    .map(|field| field.name.split('.').next().unwrap_or(&field.name))
    .collect();

  let mut field_names = Vec::new();
  let mut field_values = Vec::new();
  if !args.skip_all {
    for arg in &input.sig.inputs {
      let FnArg::Typed(pat_type) = arg else {
        continue;
      };
      let Pat::Ident(pat_ident) = &*pat_type.pat else {
        continue;
      };
      let ident = &pat_ident.ident;
      let ident_name = ident.to_string();
      // `async_trait` may rewrite `self` to `_self`; treat both as the same
      // argument for `skip` and custom-field de-duplication.
      let skip_name = if ident_name == "_self" {
        "self"
      } else {
        ident_name.as_str()
      };
      if args.skips.iter().any(|skip| skip == skip_name) || custom_names.contains(&skip_name) {
        continue;
      }
      let field_name = LitStr::new(&ident_name, ident.span());
      field_names.push(quote_spanned! {ident.span()=> #field_name });
      field_values.push(quote_spanned! {ident.span()=>
        &::tracing::debug(&#ident) as &dyn ::tracing::Value
      });
    }
  }

  for field in &args.fields {
    let field_name = LitStr::new(&field.name, field.span);
    let value = &field.value;
    field_names.push(quote_spanned! {field.span=> #field_name });
    field_values.push(match field.kind {
      FieldKind::Plain => quote_spanned! {field.span=>
        &#value as &dyn ::tracing::Value
      },
      FieldKind::Debug => quote_spanned! {field.span=>
        &::tracing::debug(&#value) as &dyn ::tracing::Value
      },
      FieldKind::Display => quote_spanned! {field.span=>
        &::tracing::display(&#value) as &dyn ::tracing::Value
      },
    });
  }

  let field_count = field_names.len();
  let span_expr = quote! {{
    if ::tracing::__private::active(#level) {
      let __rspack_tracing_name: &'static str = #name;
      let __rspack_tracing_target: &'static str = #target;
      let __rspack_tracing_file = file!();
      if __rspack_tracing_name.len() <= 0xff
        && __rspack_tracing_target.len() <= 0xfff
        && __rspack_tracing_file.len() <= 0xfff
        && #field_count <= 0xff
        && line!() <= 0xffff
      {
        // SAFETY: the pointers come from `&str` values and the fields value
        // that live for the duration of this call; the lengths are checked
        // above and encoded in the packed word.
        unsafe {
          ::tracing::__private::new_span_packed(
            __rspack_tracing_name.as_ptr(),
            __rspack_tracing_target.as_ptr(),
            __rspack_tracing_file.as_ptr(),
            &::tracing::__private::StaticFields::new(
              &[#(#field_names),*],
              &[#(#field_values),*],
            ) as *const _,
            (::tracing::__private::level_to_u8(#level) as u64)
              | (__rspack_tracing_name.len() as u64) << 8
              | (__rspack_tracing_target.len() as u64) << 16
              | (__rspack_tracing_file.len() as u64) << 28
              | (#field_count as u64) << 40
              | (line!() as u64) << 48,
            ::core::option::Option::None,
          )
        }
      } else {
        ::tracing::__private::new_span(
          __rspack_tracing_name,
          __rspack_tracing_target,
          #level,
          __rspack_tracing_file,
          line!(),
          &mut |visitor| {
            ::tracing::__private::StaticFields::new(
              &[#(#field_names),*],
              &[#(#field_values),*],
            )
            .record(visitor)
          },
          ::core::option::Option::None,
        )
      }
    } else {
      ::tracing::Span::none()
    }
  }};

  if input.sig.asyncness.is_some() {
    input.sig.asyncness = None;
    let ret: syn::Type = match &input.sig.output {
      syn::ReturnType::Default => parse_quote!(()),
      syn::ReturnType::Type(_, ty) => (**ty).clone(),
    };
    input.sig.output = parse_quote!(-> impl ::core::future::Future<Output = #ret>);
    let block = &input.block;

    let arg_idents: Vec<Ident> = input
      .sig
      .inputs
      .iter()
      .filter_map(|arg| match arg {
        FnArg::Typed(pat_type) => match &*pat_type.pat {
          Pat::Ident(pat) => Some(pat.ident.clone()),
          _ => None,
        },
        FnArg::Receiver(_) => None,
      })
      .collect();
    let span_references_args = tokens_reference(&span_expr, &arg_idents);

    let new_block: syn::Block = if !span_references_args {
      parse_quote!({
        let __rspack_tracing_future = async move #block;
        ::tracing::__private::lazy_span(__rspack_tracing_future, || #span_expr)
      })
    } else {
      parse_quote!({
        async move {
          let __rspack_tracing_span = #span_expr;
          let __rspack_tracing_future = async move #block;
          if !__rspack_tracing_span.is_disabled() {
            ::tracing::Instrument::instrument(
              __rspack_tracing_future,
              __rspack_tracing_span,
            )
            .await
          } else {
            __rspack_tracing_future.await
          }
        }
      })
    };
    *input.block = new_block;
  } else {
    let block = &input.block;
    let new_block: syn::Block = parse_quote!({
      let __rspack_tracing_span = #span_expr;
      let __rspack_tracing_guard = __rspack_tracing_span.enter();
      #block
    });
    *input.block = new_block;
  }

  Ok(quote!(#input))
}

fn level_expr(expr: Expr) -> syn::Result<Expr> {
  let Expr::Lit(ExprLit {
    lit: Lit::Str(lit), ..
  }) = &expr
  else {
    return Ok(expr);
  };

  let level = match lit.value() {
    value if value.eq_ignore_ascii_case("trace") => quote!(::tracing::Level::TRACE),
    value if value.eq_ignore_ascii_case("debug") => quote!(::tracing::Level::DEBUG),
    value if value.eq_ignore_ascii_case("info") => quote!(::tracing::Level::INFO),
    value if value.eq_ignore_ascii_case("warn") => quote!(::tracing::Level::WARN),
    value if value.eq_ignore_ascii_case("error") => quote!(::tracing::Level::ERROR),
    other => {
      return Err(syn::Error::new(
        lit.span(),
        format!("unknown tracing level `{other}`"),
      ));
    }
  };
  syn::parse2(level)
}
